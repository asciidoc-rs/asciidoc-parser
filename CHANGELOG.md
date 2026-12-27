# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

As of January 2026 and until the 1.0.0 version is released, I will only make minor version changes (incrementing the x in 0.x.0) if breaking changes are made (including changing the minimum supported Rust version). Features will now result in a patch version change (incrementing the y in 0.x.y). This brings us into closer compliance with typical SemVer practice (and follows the default behavior of release-plz).

From 1.0.0 on, see the "Stability and versioning" section of the [README](README.md#stability-and-versioning) for what the semver guarantee covers (the Rust API) and what it does not (parse output, warnings, resource-limit defaults and text formats), and for the MSRV policy.

## [0.37.2](https://github.com/asciidoc-rs/asciidoc-parser/compare/v0.37.1...v0.37.2)
_27 December 2026_

### Fixed

* Resolve links and warnings for nested includes like Asciidoctor ([#1877](https://github.com/asciidoc-rs/asciidoc-parser/pull/1877))

## [0.37.1](https://github.com/asciidoc-rs/asciidoc-parser/compare/v0.37.0...v0.37.1)
_27 December 2026_

### Added

* Tell the root document from an included file of the same name ([#1873](https://github.com/asciidoc-rs/asciidoc-parser/pull/1873))

## [0.37.0](https://github.com/asciidoc-rs/asciidoc-parser/compare/v0.36.0...v0.37.0)
_27 December 2026_

### Breaking changes

* **`WarningSeverity` has a new `Info` level between `Debug` and `Warning`** ([#1868](https://github.com/asciidoc-rs/asciidoc-parser/pull/1868)). Most callers are unaffected: comparisons such as `severity >= WarningSeverity::Warning` give the same result as before, and the enum is `#[non_exhaustive]`, so a `match` on it already has a catch-all arm. You need to act only if your code casts a severity to an integer or stores that number: `WarningSeverity::Warning` was `1` and is now `2`, and `1` now means `Info`.

#### Behavior changes

* **`Document::warnings()` can return more entries** ([#1868](https://github.com/asciidoc-rs/asciidoc-parser/pull/1868)). Unknown block macros are now reported at `Debug` severity, and `include::` directives that are dropped because they are optional, or because of `attribute-missing=drop-line`, at `Info`. If your code counts warnings or treats any warning as a failure, keep only those with `severity >= WarningSeverity::Warning`.
* **Empty text below a description list term is no longer a child block** ([#1867](https://github.com/asciidoc-rs/asciidoc-parser/pull/1867)). For a term whose text is on the line below it and is empty (for example, `{empty}`), `ListItem::has_empty_principal_text()` now returns `true`, and the item no longer has an empty paragraph as its first child block.

### Added

* Report unknown block macros and dropped includes ([#1868](https://github.com/asciidoc-rs/asciidoc-parser/pull/1868))

### Fixed

* Read a macro below a block style line in a list item as text ([#1871](https://github.com/asciidoc-rs/asciidoc-parser/pull/1871))
* Honor a locked author and record empty text below a term ([#1867](https://github.com/asciidoc-rs/asciidoc-parser/pull/1867))

## [0.36.0](https://github.com/asciidoc-rs/asciidoc-parser/compare/v0.35.1...v0.36.0)
_27 December 2026_

### Added

* [**breaking**] Bump MSRV to 1.97.0 ([#1861](https://github.com/asciidoc-rs/asciidoc-parser/pull/1861))
* Let an include handler report that a file is too large ([#1859](https://github.com/asciidoc-rs/asciidoc-parser/pull/1859))

### Fixed

* Report the right expected level for a skipped section level ([#1857](https://github.com/asciidoc-rs/asciidoc-parser/pull/1857))

## [0.35.1](https://github.com/asciidoc-rs/asciidoc-parser/compare/v0.35.0...v0.35.1)
_25 December 2026_

### Fixed

* Embed inline SVGs when data-uri is set ([#1853](https://github.com/asciidoc-rs/asciidoc-parser/pull/1853))

## [0.35.0](https://github.com/asciidoc-rs/asciidoc-parser/compare/v0.34.1...v0.35.0)
_25 December 2026_

### Breaking changes

* **`WarningKind::EmptyAttributeValue` was removed** ([#1837](https://github.com/asciidoc-rs/asciidoc-parser/pull/1837)). The parser no longer reports this warning. Most callers are unaffected; if your code names this variant, delete that reference.

### Fixed

* Match Asciidoctor on titles, icons, toc and counters ([#1851](https://github.com/asciidoc-rs/asciidoc-parser/pull/1851))
* Find callouts at the end of a line in linear time ([#1849](https://github.com/asciidoc-rs/asciidoc-parser/pull/1849))
* Match Asciidoctor on nested appendixes and missing warnings ([#1848](https://github.com/asciidoc-rs/asciidoc-parser/pull/1848))
* Match Asciidoctor on inline macro options and include fallbacks ([#1847](https://github.com/asciidoc-rs/asciidoc-parser/pull/1847))
* Match Asciidoctor on derived attributes and docinfo selection ([#1846](https://github.com/asciidoc-rs/asciidoc-parser/pull/1846))
* Match Asciidoctor on list continuations and checkboxes ([#1845](https://github.com/asciidoc-rs/asciidoc-parser/pull/1845))
* End a verbatim paragraph in a list item at a block delimiter ([#1844](https://github.com/asciidoc-rs/asciidoc-parser/pull/1844))
* Keep list items, paragraphs and tagged includes in bounds ([#1840](https://github.com/asciidoc-rs/asciidoc-parser/pull/1840))
* Parse blocks with `::` and runs of `+` lines in linear time ([#1838](https://github.com/asciidoc-rs/asciidoc-parser/pull/1838))
* Match Asciidoctor in table cells and book preambles ([#1839](https://github.com/asciidoc-rs/asciidoc-parser/pull/1839))
* [**breaking**] Match Asciidoctor on API header values, captions, blank slots ([#1837](https://github.com/asciidoc-rs/asciidoc-parser/pull/1837))

## [0.34.1](https://github.com/asciidoc-rs/asciidoc-parser/compare/v0.34.0...v0.34.1)
_24 December 2026_

### Documented

* Record that an empty caption label is read as unset ([#1814](https://github.com/asciidoc-rs/asciidoc-parser/pull/1814))

### Fixed

* Parse URLs with unclosed link text in linear time ([#1823](https://github.com/asciidoc-rs/asciidoc-parser/pull/1823))
* Parse many spans that hold macros in linear time ([#1822](https://github.com/asciidoc-rs/asciidoc-parser/pull/1822))
* Show a cross reference in link text without a nested link ([#1821](https://github.com/asciidoc-rs/asciidoc-parser/pull/1821))
* Keep a nested list whole across several blank lines ([#1820](https://github.com/asciidoc-rs/asciidoc-parser/pull/1820))
* Advance a counter in an author entry once, keep raw names raw ([#1818](https://github.com/asciidoc-rs/asciidoc-parser/pull/1818))
* Resolve formatted title references and alt text above images ([#1817](https://github.com/asciidoc-rs/asciidoc-parser/pull/1817))
* Unescape `\]` before parsing an inline macro's attributes ([#1815](https://github.com/asciidoc-rs/asciidoc-parser/pull/1815))
* Attach an indented paragraph to the innermost list item ([#1816](https://github.com/asciidoc-rs/asciidoc-parser/pull/1816))
* Read `:author_N:`, `:authors:` and email entries as written ([#1803](https://github.com/asciidoc-rs/asciidoc-parser/pull/1803))
* Merge lines below a long shorthand in linear time ([#1805](https://github.com/asciidoc-rs/asciidoc-parser/pull/1805))
* Resolve positional and named values for one attribute ([#1804](https://github.com/asciidoc-rs/asciidoc-parser/pull/1804))
* Align header title, author and attribute edge cases ([#1792](https://github.com/asciidoc-rs/asciidoc-parser/pull/1792))
* Parse long attribute lists and line runs in linear time ([#1795](https://github.com/asciidoc-rs/asciidoc-parser/pull/1795))
* Name a document by its `title` attribute or its first section ([#1788](https://github.com/asciidoc-rs/asciidoc-parser/pull/1788))
* Take only an email address from an `:author:` entry as its email ([#1794](https://github.com/asciidoc-rs/asciidoc-parser/pull/1794))
* Use the last value of a repeated name in an attribute list ([#1793](https://github.com/asciidoc-rs/asciidoc-parser/pull/1793))
* Match Asciidoctor in nine list edge cases ([#1796](https://github.com/asciidoc-rs/asciidoc-parser/pull/1796))
* Substitute an `:author:` entry before using its name parts ([#1786](https://github.com/asciidoc-rs/asciidoc-parser/pull/1786))
* Read named styles and bracketed macro text as Asciidoctor does ([#1797](https://github.com/asciidoc-rs/asciidoc-parser/pull/1797))
* Align section and reference text edge cases with Asciidoctor ([#1787](https://github.com/asciidoc-rs/asciidoc-parser/pull/1787))
* Nest a constrained span closing inside a later same-type span ([#1791](https://github.com/asciidoc-rs/asciidoc-parser/pull/1791))
* Warn when shorthand gives a block more than one ID ([#1780](https://github.com/asciidoc-rs/asciidoc-parser/pull/1780))
* Read a toc macro's own attribute list in its block accessors ([#1790](https://github.com/asciidoc-rs/asciidoc-parser/pull/1790))
* Make block accessors agree with macro attributes and `subs`

## [0.34.0](https://github.com/asciidoc-rs/asciidoc-parser/compare/v0.33.0...v0.34.0)
_22 December 2026_

**This release is a release candidate for 1.0.**

### Breaking changes

Only one change can stop code from compiling, and it affects few callers. No public item was removed or renamed, and no signature changed. Many parse results do change, to match Asciidoctor more closely; the ones most likely to affect code that calls this crate are listed under "Behavior changes". To move from 0.33.x:

* **`Attribute` and `HeaderAttributes` are no longer `UnwindSafe` or `RefUnwindSafe`** ([#1764](https://github.com/asciidoc-rs/asciidoc-parser/pull/1764)). `Document`, `Header`, `Block` and `Content` already were not. You need to act only if you pass one of these types, or a reference to one, into `std::panic::catch_unwind` or another API with an `UnwindSafe` bound. In that case, wrap the closure in `AssertUnwindSafe`. Both types are still `Send` and `Sync`.

  ```rust
  use std::panic::{AssertUnwindSafe, catch_unwind};

  // 0.33.x
  catch_unwind(|| inspect(attribute))

  // 0.34.0
  catch_unwind(AssertUnwindSafe(|| inspect(attribute)))
  ```

#### Behavior changes

The compiler does not point these out. If you snapshot parse results or rendered HTML, expect differences, and review them before you accept the new snapshots.

* **Some attributes are no longer predefined** ([#1691](https://github.com/asciidoc-rs/asciidoc-parser/pull/1691)). Unless the document or your code sets them, `attribute_value` now returns `InterpretedValue::Unset` for the attributes below, and `has_attribute` and `is_attribute_set` return `false`. The parser still applies the same defaults itself. If your code reads one of them, supply the default there, but only for `InterpretedValue::Unset`: an entry with no value, such as `:idprefix:`, gives `InterpretedValue::Set` and means an empty value.

  | Attribute | Value in 0.33.x | Default to apply when unset |
  |---|---|---|
  | `imagesdir` | set, with no value | no directory |
  | `idprefix` | `_` | `_` |
  | `idseparator` | `_` | `_` |
  | `sectnumlevels` | `3` | `3` |
  | `relfilesuffix` | `.html` | the value of `outfilesuffix` |

  In the other direction, `toc-placement` (`auto`) and `htmlsyntax` (`html`) are now predefined.
* **The `doctitle` attribute holds the title before its formatting is applied** ([#1687](https://github.com/asciidoc-rs/asciidoc-parser/pull/1687)). For `= The *bold* one`, `doc.attribute_value("doctitle")` is now `The *bold* one`, not `The <strong>bold</strong> one`. For the formatted title, use `Header::title()` or `Document::doctitle()`.
* **Some generated section IDs are different** ([#1685](https://github.com/asciidoc-rs/asciidoc-parser/pull/1685)). A subsection that repeats its parent's title now gets the `_2` suffix, where the parent used to get it. Text between `<` and `>` in a title is now part of the ID. Check any stored links to generated IDs.
* **Fewer inline anchors are in the `Catalog`** ([#1723](https://github.com/asciidoc-rs/asciidoc-parser/pull/1723), [#1738](https://github.com/asciidoc-rs/asciidoc-parser/pull/1738), [#1746](https://github.com/asciidoc-rs/asciidoc-parser/pull/1746)). Inline anchors in section and block titles, IDs on formatted text (`[#id]#text#`), and anchors in styled paragraphs such as `[quote]` are still rendered, but `Catalog::entry` no longer finds them. A cross reference to one shows `[id]` and reports `WarningKind::PossibleInvalidReference`. To make such a target referenceable, put a block anchor (`[[id]]` or `[#id]`) on the line above the section or block.
* **Macro attribute lists do not read shorthand** ([#1690](https://github.com/asciidoc-rs/asciidoc-parser/pull/1690)). In `image::a.png[.thumb]`, `.thumb` is now the alt text and not a role. In your documents, write `image::a.png[role=thumb]`, or put `[.thumb]` on the line above a block macro.
* **Block metadata with no block below it is dropped** ([#1689](https://github.com/asciidoc-rs/asciidoc-parser/pull/1689)). It used to become a paragraph.
* **`IndexTerm::terms` is filled in for concealed terms** ([#1683](https://github.com/asciidoc-rs/asciidoc-parser/pull/1683)). `(((p, s, t)))` and `indexterm:[p, s, t]` now give `["p", "s", "t"]`, where the list used to be empty. If your renderer treats an empty list as the sign of a concealed term, check `visible_term` in `render_index_term` instead. The list can hold more than three values; an index with three levels should read the first three.
* **`XrefSignifier::label` can be empty** ([#1715](https://github.com/asciidoc-rs/asciidoc-parser/pull/1715)). This happens for a reference to an unnumbered chapter. A custom `render_xref` that builds its own text from the signifier should then show only the title.

### Added

* Add Document::attribute_inlines for attribute value trees ([#1764](https://github.com/asciidoc-rs/asciidoc-parser/pull/1764))

### Documented

* Record Asciidoctor's cataloging of passthrough anchors as a quirk ([#1751](https://github.com/asciidoc-rs/asciidoc-parser/pull/1751))
* Correct stale notes found by the 1.0 readiness scan ([#1708](https://github.com/asciidoc-rs/asciidoc-parser/pull/1708))

### Fixed

* End a description list at an attribute line above a later term ([#1765](https://github.com/asciidoc-rs/asciidoc-parser/pull/1765))
* Match Asciidoctor on titles, authors, reftext and CRLF ([#1760](https://github.com/asciidoc-rs/asciidoc-parser/pull/1760))
* Read quoted paragraphs and attribution lines as Asciidoctor does ([#1759](https://github.com/asciidoc-rs/asciidoc-parser/pull/1759))
* Start an inline node after an attribute reference that expands to nothing ([#1758](https://github.com/asciidoc-rs/asciidoc-parser/pull/1758))
* Keep a list item's block anchor lines inside the item ([#1757](https://github.com/asciidoc-rs/asciidoc-parser/pull/1757))
* Resolve cataloged reference texts before the content is built
* Resolve attribute references in the block style above the document title ([#1755](https://github.com/asciidoc-rs/asciidoc-parser/pull/1755))
* Match anchors by location in one-line texts too
* Drop list item metadata stranded by a blank line ([#1753](https://github.com/asciidoc-rs/asciidoc-parser/pull/1753))
* Match anchors by location in texts whose lines line up ([#1754](https://github.com/asciidoc-rs/asciidoc-parser/pull/1754))
* Skip the anchor scan for a text that spells no anchor
* Match each cataloged anchor to the one written where it is ([#1744](https://github.com/asciidoc-rs/asciidoc-parser/pull/1744))
* Pin that a quoted span's id never reaches the catalog in every context ([#1749](https://github.com/asciidoc-rs/asciidoc-parser/pull/1749))
* Resolve a relative leveloffset from its value as written ([#1748](https://github.com/asciidoc-rs/asciidoc-parser/pull/1748))
* Match Asciidoctor's anchor cataloging in header and CSV cells ([#1742](https://github.com/asciidoc-rs/asciidoc-parser/pull/1742))
* Register inline anchors from the source, as Asciidoctor does
* Take the document title past blank lines and comments ([#1745](https://github.com/asciidoc-rs/asciidoc-parser/pull/1745))
* Locate inline nodes exactly in content joined from several lines ([#1747](https://github.com/asciidoc-rs/asciidoc-parser/pull/1747))
* Catalog inline anchors only where Asciidoctor does ([#1746](https://github.com/asciidoc-rs/asciidoc-parser/pull/1746))
* Let preprocessor conditionals see header-assigned attributes ([#1735](https://github.com/asciidoc-rs/asciidoc-parser/pull/1735))
* Read leveloffset with Ruby's to_i as Asciidoctor does ([#1741](https://github.com/asciidoc-rs/asciidoc-parser/pull/1741))
* Read sectnumlevels as Ruby's to_i for heading numbers ([#1728](https://github.com/asciidoc-rs/asciidoc-parser/pull/1728))
* Use the later of a reftext attribute and a block anchor reftext ([#1743](https://github.com/asciidoc-rs/asciidoc-parser/pull/1743))
* Keep attribute references in a section title anchor's reftext ([#1739](https://github.com/asciidoc-rs/asciidoc-parser/pull/1739))
* Number chapter and part styled sections as Asciidoctor does ([#1737](https://github.com/asciidoc-rs/asciidoc-parser/pull/1737))
* Leave section titles', block titles' and spans' ids out of the catalog ([#1738](https://github.com/asciidoc-rs/asciidoc-parser/pull/1738))
* Show a heading's resolved text in references to it ([#1722](https://github.com/asciidoc-rs/asciidoc-parser/pull/1722))
* Catalog only a list item's leading anchor, as Asciidoctor does ([#1723](https://github.com/asciidoc-rs/asciidoc-parser/pull/1723))
* Align empty and rebuilt author entries with Asciidoctor ([#1707](https://github.com/asciidoc-rs/asciidoc-parser/pull/1707))
* Nest a constrained span over a same-type span as Asciidoctor does ([#1702](https://github.com/asciidoc-rs/asciidoc-parser/pull/1702))
* Use special section signifiers in article cross references ([#1721](https://github.com/asciidoc-rs/asciidoc-parser/pull/1721))
* Number cross references to sections too deep for sectnumlevels ([#1720](https://github.com/asciidoc-rs/asciidoc-parser/pull/1720))
* Bracket references in a title converted for link text ([#1719](https://github.com/asciidoc-rs/asciidoc-parser/pull/1719))
* Leave the document title's inline anchors out of the catalog ([#1718](https://github.com/asciidoc-rs/asciidoc-parser/pull/1718))
* Apply reftext substitutions to a document's reference text ([#1711](https://github.com/asciidoc-rs/asciidoc-parser/pull/1711))
* Use chapter and part signifiers in book cross references ([#1715](https://github.com/asciidoc-rs/asciidoc-parser/pull/1715))
* Register a list's ID in the document catalog ([#1714](https://github.com/asciidoc-rs/asciidoc-parser/pull/1714))
* Let a section title anchor's reftext win over a reftext attribute ([#1712](https://github.com/asciidoc-rs/asciidoc-parser/pull/1712))
* Resolve cross references in the document title ([#1713](https://github.com/asciidoc-rs/asciidoc-parser/pull/1713))
* Leave authorcount unset until the header assigns it ([#1709](https://github.com/asciidoc-rs/asciidoc-parser/pull/1709))
* Locate a doctitle title only at an entry that stored it ([#1705](https://github.com/asciidoc-rs/asciidoc-parser/pull/1705))
* Build the title line after the header, and only if it stands ([#1710](https://github.com/asciidoc-rs/asciidoc-parser/pull/1710))
* Align the document title and doctitle attribute with Asciidoctor ([#1706](https://github.com/asciidoc-rs/asciidoc-parser/pull/1706))
* Skip the attribute pass in inline macro attribute lists ([#1701](https://github.com/asciidoc-rs/asciidoc-parser/pull/1701))
* Keep markup in the text of a cross reference to the document ([#1699](https://github.com/asciidoc-rs/asciidoc-parser/pull/1699))
* Derive author name parts at the end of the header ([#1704](https://github.com/asciidoc-rs/asciidoc-parser/pull/1704))
* Restore doctitle after an entry below the title empties it ([#1703](https://github.com/asciidoc-rs/asciidoc-parser/pull/1703))
* Recognize special header entries by their stored attribute name ([#1700](https://github.com/asciidoc-rs/asciidoc-parser/pull/1700))
* Parse an AsciiDoc cell's header as a document header ([#1698](https://github.com/asciidoc-rs/asciidoc-parser/pull/1698))
* Align predefined and document-level attributes with Asciidoctor ([#1691](https://github.com/asciidoc-rs/asciidoc-parser/pull/1691))
* Align inline macro, link and cross-reference edge cases with Asciidoctor ([#1690](https://github.com/asciidoc-rs/asciidoc-parser/pull/1690))
* Align block metadata handling with Asciidoctor ([#1689](https://github.com/asciidoc-rs/asciidoc-parser/pull/1689))
* Restore the non-test build of the library ([#1696](https://github.com/asciidoc-rs/asciidoc-parser/pull/1696))
* Align document header and preamble handling with Asciidoctor ([#1688](https://github.com/asciidoc-rs/asciidoc-parser/pull/1688))
* Align table parsing edge cases with Asciidoctor ([#1686](https://github.com/asciidoc-rs/asciidoc-parser/pull/1686))
* Substitute attribute values the way Asciidoctor does ([#1687](https://github.com/asciidoc-rs/asciidoc-parser/pull/1687))
* Align list continuation and nesting edge cases with Asciidoctor ([#1684](https://github.com/asciidoc-rs/asciidoc-parser/pull/1684))
* Record all three levels in IndexTerm::terms ([#1683](https://github.com/asciidoc-rs/asciidoc-parser/pull/1683))
* Generate section IDs in document order and from the full title text ([#1685](https://github.com/asciidoc-rs/asciidoc-parser/pull/1685))
* Align apostrophe, dash and monospace edge cases with Asciidoctor ([#1682](https://github.com/asciidoc-rs/asciidoc-parser/pull/1682))
* Apply subs, hardbreaks and styles to styled paragraphs as Asciidoctor does ([#1681](https://github.com/asciidoc-rs/asciidoc-parser/pull/1681))
* Ignore trailing whitespace on every source line, as Asciidoctor does ([#1680](https://github.com/asciidoc-rs/asciidoc-parser/pull/1680))

## [0.33.0](https://github.com/asciidoc-rs/asciidoc-parser/compare/v0.32.0...v0.33.0)
_19 December 2026_

### Breaking changes

This release finishes the API cleanup before 1.0. Most of the changes are renames or signature changes that the compiler points out. Parse results and rendered HTML are unchanged except for the behavior change listed at the end. To move from 0.32.x:

#### Renamed and removed items

* **Renamed accessors** ([#1618](https://github.com/asciidoc-rs/asciidoc-parser/pull/1618), [#1620](https://github.com/asciidoc-rs/asciidoc-parser/pull/1620)). The behavior is the same.
  * `Content::rendered_html()` → `Content::rendered()`, and `IsBlock::rendered_html_content()` → `IsBlock::rendered_content()`. They return the output of the parser's inline renderer, which is HTML unless you installed a custom one.
  * `type_()` → `kind()` on `Break`, `ListBlock`, `MediaBlock` and `QuoteBlock`.
  * `BuiltInContext::from_str(name)` → `BuiltInContext::from_name(name)`. It still returns `Option`.
* **`warnings::WarningType` is now `warnings::WarningKind`** ([#1620](https://github.com/asciidoc-rs/asciidoc-parser/pull/1620)). There is no deprecated alias. Its `Debug` output now spells the type `WarningKind::…`.
* **Items that are no longer public** ([#1620](https://github.com/asciidoc-rs/asciidoc-parser/pull/1620)):
  * `parser::AllowableValue`.
  * `Attrlist::empty(span)`.
  * `Parser::resolve_show_title()`. Use `Document::show_title()`.
  * `QuoteBlock::blocks()`. Use `child_blocks()`, as for every other block type.
* **Removed `From` impls** ([#1620](https://github.com/asciidoc-rs/asciidoc-parser/pull/1620)). `impl From<Span<'src>> for Content<'src>` is gone. `impl From<Cow<'_, char>> for CowStr<'_>` is gone too; use `CowStr::from(c)` with the `char` itself.
* **`ChildBlocks` has two lifetimes** ([#1619](https://github.com/asciidoc-rs/asciidoc-parser/pull/1619)). Replace `ChildBlocks<'_>` with `ChildBlocks<'_, '_>`. In return, the inherent `child_blocks()` on `SectionBlock`, `ListBlock`, `ListItem`, `AdmonitionBlock`, `Preamble`, `CompoundDelimitedBlock` and the leaf and table blocks now yields `&Block<'src>`, so helpers that return a child's `Span<'src>` compile.

#### `#[non_exhaustive]` enums, structs and variants

* **Enums** ([#1625](https://github.com/asciidoc-rs/asciidoc-parser/pull/1625)). A `match` on any of these outside the crate now needs a `_ =>` arm: `SectionType`, `SimpleBlockStyle`, `ContentModel`, `ListItemMarker`, `StemNotation`, `CalloutGuard`, `Fidelity` and `RawOrigin`. For `RawOrigin`, match the origins you can vouch for (such as `Passthrough`) and treat the `_` arm like `Substitution`: raw output of unknown source.
* **Struct** ([#1625](https://github.com/asciidoc-rs/asciidoc-parser/pull/1625)). `ReferenceWarning` can no longer be built with a struct literal or destructured without `..` outside the crate.
* **Struct variants** ([#1625](https://github.com/asciidoc-rs/asciidoc-parser/pull/1625)). Patterns on `InlineNode::Text`, `InlineNode::CharRef`, `InlineNode::Raw`, `InlineNode::LineBreak`, `UiKind::Menu` and `ListItemMarker::DefinedTerm` must end with `..`.
* **`WarningKind` payloads have named fields** ([#1625](https://github.com/asciidoc-rs/asciidoc-parser/pull/1625)). Every variant that carries data now uses named fields (such as `id`, `target`, `limit` and `expected`/`actual`) and is `#[non_exhaustive]`. The `Display` messages are unchanged; the `Debug` output now has the struct form.

  ```rust
  // 0.32.x
  WarningType::DuplicateId(id) => …
  WarningType::ListItemOutOfSequence(expected, actual) => …

  // 0.33.0
  WarningKind::DuplicateId { id, .. } => …
  WarningKind::ListItemOutOfSequence { expected, actual, .. } => …
  ```

#### Attribute lookups

* **`attribute_value` returns `Cow<'_, InterpretedValue>`** ([#1621](https://github.com/asciidoc-rs/asciidoc-parser/pull/1621)). This applies to `Parser`, `Document`, `AsciiDocCell`, `RenderContext`, `IncludeContext`, `DocinfoContext`, `ImageContext` and `SvgContext`. Stored values are borrowed instead of cloned. `assert_eq!` against an `InterpretedValue` still compiles, in either order. Otherwise:
  * To match on the variant, write `match &*value { … }`.
  * To keep the value past the borrow, call `.into_owned()`.
  * The new `InterpretedValue::as_str() -> Option<&str>` and `InterpretedValue::is_set() -> bool` often replace a `match`, and work directly on the `Cow`.
* **Attribute and option names are `&str`** ([#1621](https://github.com/asciidoc-rs/asciidoc-parser/pull/1621)). `attribute_value`, `has_attribute` and `is_attribute_set` on the same eight types, and `Attrlist::has_option`, take `name: &str` instead of a generic `N: AsRef<str>`. Pass `&name` where you passed a `String`. Code that named the type parameter, as in `attribute_value::<&str>(..)`, must drop it.

  ```rust
  // 0.32.x
  if let InterpretedValue::Value(v) = doc.attribute_value(name) { use_it(v); }

  // 0.33.0
  if let Some(v) = doc.attribute_value(&name).as_str() { use_it(v); }
  ```

* **Read a parsed document's attributes from `Document`, not `Parser`** ([#1624](https://github.com/asciidoc-rs/asciidoc-parser/pull/1624)). No signature changed here, but `Parser::attribute_value`, `has_attribute`, `is_attribute_set` and `apply_substitutions` are now specified only for the configured baseline (built-in defaults and attributes set through the builder API). What they report for an attribute the last parsed document assigned is unspecified and may change in a later release. Use `Document::attribute_value` and friends, and the new `Document::apply_substitutions(&parser, text, group)` to run substitutions against a document's final attributes.

#### Handler and renderer traits

* **`InlineRenderer` methods take their arguments in one order** ([#1622](https://github.com/asciidoc-rs/asciidoc-parser/pull/1622)): the node (or value or params struct), then any already-rendered children, then `&RenderContext`, then `dest`. Most methods gain a `context` argument:

  | Method | 0.32.x | 0.33.0 |
  |---|---|---|
  | `render_special_character` | `(type_, dest)` | `(type_, context, dest)` |
  | `render_styled` | `(styled, body, dest)` | `(styled, body, context, dest)` |
  | `render_stem` | `(stem, dest)` | `(stem, context, dest)` |
  | `render_character_replacement` | `(type_, dest)` | `(type_, context, dest)` |
  | `render_line_break` | `(dest)` | `(context, dest)` |
  | `render_link` | `(link, link_text, dest)` | `(link, link_text, context, dest)` |
  | `render_anchor` | `(anchor, reftext, dest)` | `(anchor, reftext, context, dest)` |
  | `render_xref` | `(params, dest)` | `(params, context, dest)` |
  | `render_index_term` | `(index_term, visible_term, dest)` | `(index_term, visible_term, context, dest)` |
  | `render_footnote` | `(footnote, dest)` | `(footnote, context, dest)` |
  | `image_uri` | `(target, context, asset_dir_key)` | `(target, asset_dir_key, context)` |

  `render_image`, `render_icon`, `render_callout` and `icon_uri` are unchanged. `XrefRenderParams::roles` is now `&[CowStr<'_>]` instead of `&[String]`.

* **`render_button`, `render_keyboard` and `render_menu` are replaced by `render_ui`** ([#1622](https://github.com/asciidoc-rs/asciidoc-parser/pull/1622)). It receives the `Ui` node and matches on `ui.kind`. Pass the kinds you don't handle on to `HtmlInlineRenderer`, as you would for `render_styled`.

  ```rust
  // 0.32.x
  fn render_button(&self, text: &str, dest: &mut String) { … }
  fn render_keyboard(&self, keys: &[CowStr<'_>], dest: &mut String) { … }

  // 0.33.0
  fn render_ui(&self, ui: &Ui<'_>, context: &RenderContext, dest: &mut String) {
      match &ui.kind {
          UiKind::Button(text) => { … }
          _ => HtmlInlineRenderer::default().render_ui(ui, context, dest),
      }
  }
  ```

* **`ImageFileHandler` and `SvgFileHandler` take a context struct** ([#1622](https://github.com/asciidoc-rs/asciidoc-parser/pull/1622)), like the include and docinfo handlers. Read the target with `context.target()`. The context also has `attribute_value`, `has_attribute`, `is_attribute_set` and `safe_mode`. The return types are unchanged. A custom renderer that calls a handler itself can build the argument with `ImageContext::new(target, render_context)` or `SvgContext::new(target, render_context)`.

  ```rust
  // 0.32.x
  fn resolve_image(&self, target: &str, context: &RenderContext) -> Option<Vec<u8>>;
  fn resolve_svg(&self, target: &str, context: &RenderContext) -> Option<String>;

  // 0.33.0
  fn resolve_image(&self, context: &ImageContext<'_>) -> Option<Vec<u8>>;
  fn resolve_svg(&self, context: &SvgContext<'_>) -> Option<String>;
  ```

#### Auto traits

* `Catalog`, `FootnoteEntry` and `CatalogResolver` no longer implement `UnwindSafe` and `RefUnwindSafe`, because a footnote now keeps the render context it was written in, which holds the parser's handlers ([#1622](https://github.com/asciidoc-rs/asciidoc-parser/pull/1622)). Wrap values in `std::panic::AssertUnwindSafe` if you pass them to `catch_unwind`.

#### Behavior changes

* **`IsBlock::title()` on a `Document` returns the header's title** ([#1623](https://github.com/asciidoc-rs/asciidoc-parser/pull/1623)). It used to return `None` always. It now returns `Header::title()`, subtitle included, and ignores a `:title:` override, which `Document::doctitle()` still applies. `title_source()` and `title_content()` remain `None` for a document; use `Header::title_source()` and `Header::title_inlines()`.

### Added

* Make Parser configuration-only and add Document::apply_substitutions ([#1624](https://github.com/asciidoc-rs/asciidoc-parser/pull/1624))
* Add Display for Warning and ReferenceWarning ([#1617](https://github.com/asciidoc-rs/asciidoc-parser/pull/1617))
* Resolve linenums and language precedence on source blocks ([#1573](https://github.com/asciidoc-rs/asciidoc-parser/pull/1573))

### Documented

* Document what the semver guarantee covers after 1.0 ([#1616](https://github.com/asciidoc-rs/asciidoc-parser/pull/1616))

### Fixed

* Keep the source lifetime through inherent child_blocks() accessors ([#1619](https://github.com/asciidoc-rs/asciidoc-parser/pull/1619))
* Return the header's title from IsBlock::title for Document ([#1623](https://github.com/asciidoc-rs/asciidoc-parser/pull/1623))
* Drop callouts from a block's modified subs when it has none ([#1594](https://github.com/asciidoc-rs/asciidoc-parser/pull/1594))
* Make the linear-time tests robust to load on the test runner ([#1605](https://github.com/asciidoc-rs/asciidoc-parser/pull/1605))
* Normalize CRLF line endings in delimited verse block content ([#1603](https://github.com/asciidoc-rs/asciidoc-parser/pull/1603))
* Apply specialcharacters and replacements subs to block image alt text ([#1591](https://github.com/asciidoc-rs/asciidoc-parser/pull/1591))
* Apply substitutions to the content of an unterminated raw block ([#1602](https://github.com/asciidoc-rs/asciidoc-parser/pull/1602))
* Normalize CRLF line endings in table cell content ([#1604](https://github.com/asciidoc-rs/asciidoc-parser/pull/1604))
* Strip leading and trailing blank lines from verbatim and raw blocks ([#1595](https://github.com/asciidoc-rs/asciidoc-parser/pull/1595))
* Keep inline markup in block titles in the test renderer ([#1593](https://github.com/asciidoc-rs/asciidoc-parser/pull/1593))
* Drop a standalone line comment instead of an empty paragraph ([#1592](https://github.com/asciidoc-rs/asciidoc-parser/pull/1592))
* Render discrete headings as bare hN.discrete in the test DOM ([#1590](https://github.com/asciidoc-rs/asciidoc-parser/pull/1590))
* Normalize CRLF line endings in verbatim block content ([#1598](https://github.com/asciidoc-rs/asciidoc-parser/pull/1598))
* Add MathJax delimiters to stem block content in the test renderer ([#1597](https://github.com/asciidoc-rs/asciidoc-parser/pull/1597))
* Render raw delimited and media block titles once in the test virtual DOM ([#1599](https://github.com/asciidoc-rs/asciidoc-parser/pull/1599))
* Strip indentation like Asciidoctor in paragraphs and list text ([#1578](https://github.com/asciidoc-rs/asciidoc-parser/pull/1578))
* Stop a continuation verbatim paragraph at a sibling list marker ([#1577](https://github.com/asciidoc-rs/asciidoc-parser/pull/1577))
* End an indented block below an attached list block at list items ([#1576](https://github.com/asciidoc-rs/asciidoc-parser/pull/1576))
* Keep a line that follows an attached block inside its list item ([#1575](https://github.com/asciidoc-rs/asciidoc-parser/pull/1575))
* Render source/listing paragraphs and pre.highlight in the test virtual DOM ([#1571](https://github.com/asciidoc-rs/asciidoc-parser/pull/1571))
* Parse fenced code block info string like Asciidoctor ([#1572](https://github.com/asciidoc-rs/asciidoc-parser/pull/1572))

### Updated dependencies

* Return borrowed attribute values and take &str attribute names ([#1621](https://github.com/asciidoc-rs/asciidoc-parser/pull/1621))
* Make InlineRenderer and file-handler signatures uniform ([#1622](https://github.com/asciidoc-rs/asciidoc-parser/pull/1622))
* Rename rendered_html accessors to format-neutral names ([#1618](https://github.com/asciidoc-rs/asciidoc-parser/pull/1618))

## [0.32.0](https://github.com/asciidoc-rs/asciidoc-parser/compare/v0.31.3...v0.32.0)
_18 December 2026_

### Breaking changes

This release makes a series of API changes before 1.0 so that the crate can keep growing without more breaking changes later. Most of them are renames or signature changes that the compiler points out. Rendered HTML is unchanged except for the behavior changes listed at the end. To move from 0.31.x:

#### Types and names

* **`Document` has no lifetime parameter** ([#1486](https://github.com/asciidoc-rs/asciidoc-parser/pull/1486)). Replace `Document<'_>` and `Document<'static>` with `Document`.
* **Renamed types** ([#1528](https://github.com/asciidoc-rs/asciidoc-parser/pull/1528)). `blocks::QuoteType` is now `blocks::QuoteBlockType`, and `document::Footnote` (the catalog entry) is now `document::FootnoteEntry`. `inlines::Footnote` keeps its name.
* **Renamed accessors** ([#1533](https://github.com/asciidoc-rs/asciidoc-parser/pull/1533)):
  * `Catalog::get_ref(id)` → `Catalog::entry(id)`.
  * `Catalog::resolve_id(..)` now returns `Option<&str>` instead of `Option<String>`. Add `.map(str::to_owned)` where you need an owned string.
  * `AdmonitionVariant::name()` and `QuoteBlockType::name()` → `as_str()`.
  * `AdmonitionBlock::name()` is removed. Use `admonition.variant().as_str()`.
  * `Warning.source` → `Warning.location`, and `Warning.warning` → `Warning.kind`.
* **`CowStr` is an opaque struct** ([#1526](https://github.com/asciidoc-rs/asciidoc-parser/pull/1526)). You can no longer build or match on `CowStr::Borrowed`, `CowStr::Boxed` or `CowStr::Inlined`. Build values with `CowStr::from(..)` (from `&str`, `String`, `char` or `Cow<str>`) and read them with `Deref`, `as_str()`, `AsRef<str>`, `Display` or `into_string()`. Where you matched `CowStr::Borrowed(s)` to get a source-lifetime `&'src str`, call `as_borrowed()`. `strings::InlineStr` and `strings::StringTooLongError` are no longer public. `CowStr`'s `Debug` output is now just the quoted text, such as `"abc"`.
* **`AsciiDocCell` is an opaque struct** ([#1509](https://github.com/asciidoc-rs/asciidoc-parser/pull/1509)). Code that matched on `AsciiDocCell::Borrowed` or `AsciiDocCell::Owned` must use its accessor methods instead (`blocks()`, `title()`, `attribute_value()`, …), which are unchanged. The type is now exported as `asciidoc_parser::blocks::AsciiDocCell`.
* **`Image::restored_target_ranges` is no longer public** ([#1508](https://github.com/asciidoc-rs/asciidoc-parser/pull/1508)).
* **`SourceLine` has named fields** ([#1531](https://github.com/asciidoc-rs/asciidoc-parser/pull/1531)). Replace `.0` with `.file` and `.1` with `.line`.

#### `#[non_exhaustive]` enums and structs

* **Enums** ([#1503](https://github.com/asciidoc-rs/asciidoc-parser/pull/1503)). A `match` on any of these outside the crate now needs a `_ =>` arm: `InlineNode`, `StyleVariant`, `CharRef`, `UiKind`, `RefVariant`, `LinkForm`, `SubstitutionStep`, `SubstitutionGroup`, `Transform`, `CharacterReplacementType`, `ListType`, `BreakType`, `MediaType`, `TableCellContent`, `TocMode`, `XrefStyle`, `RefType` and `DocinfoLocation`.
* **Structs** ([#1531](https://github.com/asciidoc-rs/asciidoc-parser/pull/1531)). These can no longer be built with a struct literal or destructured without `..` outside the crate: the inline nodes `Styled`, `Ref`, `Image`, `Footnote`, `Anchor`, `Callout`, `IndexTerm`, `Stem` and `Ui`, plus `PassthroughOrigin`, `PassthroughWrapper`, `XrefRenderParams`, `ResolvedReference`, `DerivedReference`, `XrefSignifier`, `RefEntry`, `ImageReference`, `FootnoteEntry`, `Origin`, `SourceLine` and `DefaultPathResolver`. A custom `ReferenceResolver` can use the new `XrefSignifier::new(label, emphasize)` and `DerivedReference::new(href, text)` constructors. To change `DefaultPathResolver`'s separator, start from `DefaultPathResolver::default()` and assign `file_separator`.

#### `Parser` and rendering

* **The `parser` argument is gone from `render_with` and `resolve_references`** ([#1525](https://github.com/asciidoc-rs/asciidoc-parser/pull/1525)). A document now keeps the path resolver and image/SVG handlers it was parsed with.

  ```rust
  // 0.31.x
  content.render_with(&renderer, &parser);
  doc.resolve_references(&resolver, &renderer, &parser);

  // 0.32.0
  content.render_with(&renderer);
  doc.resolve_references(&resolver, &renderer);
  ```

* **The `_silent` intrinsic-attribute builders are removed** ([#1554](https://github.com/asciidoc-rs/asciidoc-parser/pull/1554)). `with_intrinsic_attribute` and `with_intrinsic_attribute_bool` now take `impl Into<IntrinsicAttributeOptions>`, so a call that passes a bare `ModificationContext` compiles unchanged. Replace the silent forms like this:

  ```rust
  // 0.31.x
  parser.with_intrinsic_attribute_silent("backend", "html5", ModificationContext::ApiOnly)

  // 0.32.0
  parser.with_intrinsic_attribute(
      "backend",
      "html5",
      IntrinsicAttributeOptions::new(ModificationContext::ApiOnly).silent_when_locked(true),
  )
  ```

#### Handler and renderer traits

* **Handlers must be `Send + Sync`** ([#1513](https://github.com/asciidoc-rs/asciidoc-parser/pull/1513)). `InlineRenderer`, `PathResolver`, `IncludeFileHandler`, `DocinfoFileHandler`, `SvgFileHandler` and `ImageFileHandler` now have `Send + Sync` supertraits, which makes `Parser` `Send`. Stateless handlers need no change. A handler that keeps state in `Cell`, `RefCell` or `Rc` must switch to atomics, `Mutex` or `Arc`. The blanket handler impls for `Rc<T>` are now impls for `Arc<T>`, so pass an `Arc` where you passed an `Rc`.
* **`IncludeFileHandler` and `DocinfoFileHandler` take a context struct** ([#1532](https://github.com/asciidoc-rs/asciidoc-parser/pull/1532)). Read the old arguments from the context. It also has `attribute_value`, `has_attribute`, `is_attribute_set` and `safe_mode`, which replace the `&Parser` argument.

  ```rust
  // 0.31.x
  fn resolve_target<'src>(
      &self,
      source: Option<&str>,
      target: &str,
      attrlist: &Attrlist<'src>,
      parser: &Parser,
  ) -> IncludeResolution;
  fn resolve_docinfo(
      &self,
      docinfodir: Option<&str>,
      file_name: &str,
      parser: &Parser,
  ) -> Option<String>;

  // 0.32.0
  fn resolve_target(&self, context: &IncludeContext<'_>) -> IncludeResolution;
  // use context.source(), context.target(), context.attrlist()
  fn resolve_docinfo(&self, context: &DocinfoContext<'_>) -> Option<String>;
  // use context.docinfodir(), context.file_name()
  ```

* **`InlineRenderer` takes inline nodes for styled text, STEM and anchors** ([#1535](https://github.com/asciidoc-rs/asciidoc-parser/pull/1535)). `parser::QuoteType` and `parser::QuoteScope` are removed. Read `variant` (a `StyleVariant`), `form` (a `SpanForm`), `id`, `roles` and `attrs` from the `Styled` node instead. Inline STEM, which used to arrive at `render_styled` as the `AsciiMath`/`LatexMath` quote types, now goes to the new `render_stem` method. The default methods produce the same HTML as before.

  ```rust
  // 0.31.x
  fn render_styled(&self, type_: QuoteType, scope: QuoteScope, attrlist: &Attrlist<'_>,
                   id: Option<String>, body: &str, dest: &mut String);
  fn render_anchor(&self, id: &str, reftext: Option<String>, dest: &mut String);

  // 0.32.0
  fn render_styled(&self, styled: &Styled<'_>, body: &str, dest: &mut String);
  fn render_stem(&self, stem: &Stem<'_>, dest: &mut String);
  fn render_anchor(&self, anchor: &Anchor<'_>, reftext: Option<&str>, dest: &mut String);
  ```

* **`IsBlock` is sealed** ([#1529](https://github.com/asciidoc-rs/asciidoc-parser/pull/1529)). Code outside the crate can no longer implement it. `child_blocks_mut` and `content_mut` are no longer public; use `child_blocks()` for read-only access.
* **`IsBlock` is usable as a trait object** ([#1551](https://github.com/asciidoc-rs/asciidoc-parser/pull/1551)). As a result, `PartialEq` and `Eq` are no longer supertraits, so generic code that compares blocks needs `B: IsBlock<'src> + PartialEq`. `IsBlock::has_option` now takes `&str` instead of a generic `AsRef<str>`: pass `&name` for a `String`. (`Attrlist::has_option` is still generic.)
* **Accessors no longer borrow the receiver for `'src`** ([#1519](https://github.com/asciidoc-rs/asciidoc-parser/pull/1519)). Methods that took `&'src self` now take `&self`. This mostly gives callers more freedom: a returned `Span<'src>` can outlive the block it came from. Results that point into data the value owns (such as `Attrlist::id`, `ElementAttribute::value`, `Content::rendered_html`, `&[InlineNode]` and the `child_blocks` iterators) are now tied to the `&self` borrow, so code that kept them for `'src` must keep the owner alive. Generic code that calls the `IsBlock` methods `declared_style`, `resolved_style`, `resolved_context`, `id`, `roles`, `options` or `has_option` through a borrow shorter than `'src` needs a `where 'src: 'a` bound. `resolved_context` now returns `CowStr<'a>`.

#### Auto traits

* Most public block, inline and document types no longer implement `UnwindSafe` and `RefUnwindSafe`, because they now keep the handlers they were parsed with (as `Arc<dyn …>`). Wrap values in `std::panic::AssertUnwindSafe` if you pass them to `catch_unwind`. `HtmlInlineRenderer` and `RefType` now implement `Copy`.

#### Behavior changes

* **Special sections are numbered only when `sectnums` is `all`** ([#1491](https://github.com/asciidoc-rs/asciidoc-parser/pull/1491)), matching Asciidoctor. With a bare `:sectnums:`, a preface, glossary and the like (and their subsections) are no longer numbered, and they no longer advance the section counter, so the sections after them can get different numbers. Appendices keep their letters. A bare `:sectnums:` now reads back as `InterpretedValue::Set`, not `Value("all")`.
* **`allow-uri-read` and the inactive `safe-mode-*` flags can only be set through the API** ([#1481](https://github.com/asciidoc-rs/asciidoc-parser/pull/1481)). A document entry for them is now rejected with an `AttributeValueIsLocked` warning. To enable `allow-uri-read`, use `Parser::with_intrinsic_attribute`.
* **New resource limits.** They are on by default and are all API-only attributes, so you can raise or unset them with `Parser::with_intrinsic_attribute` if real documents hit them:
  * `max-attribute-value-size` now defaults to 4096 bytes in `Safe` and `Server` modes as well as `Secure`. Only `Unsafe` is unlimited ([#1540](https://github.com/asciidoc-rs/asciidoc-parser/pull/1540)).
  * `max-attribute-expansion-size` (default 64 MiB in every mode) limits the total bytes attribute references can add to a document. References past it stay as literal `{name}` text, with a `MaxAttributeExpansionExceeded` warning ([#1547](https://github.com/asciidoc-rs/asciidoc-parser/pull/1547)).
  * `max-include-count` (default 10,000) and `max-include-size` (default 64 MiB) limit include expansion per document, and an AsciiDoc include of a target that is already being expanded with the same attribute list is refused. These report `MaxIncludeCountExceeded`, `MaxIncludeSizeExceeded` and `RecursiveInclude` warnings ([#1484](https://github.com/asciidoc-rs/asciidoc-parser/pull/1484)).

### Added

* Honor the source-language document attribute ([#1564](https://github.com/asciidoc-rs/asciidoc-parser/pull/1564))
* Honor indent, source-indent, and tabsize on styled verbatim paragraphs ([#1561](https://github.com/asciidoc-rs/asciidoc-parser/pull/1561))
* Honor indent, source-indent, and tabsize on verbatim blocks ([#1558](https://github.com/asciidoc-rs/asciidoc-parser/pull/1558))
* Expose the inline tree of a quote block's attribution and citation ([#1557](https://github.com/asciidoc-rs/asciidoc-parser/pull/1557))
* [**breaking**] Replace silent intrinsic-attribute builders with an options value ([#1554](https://github.com/asciidoc-rs/asciidoc-parser/pull/1554))
* Make IsBlock usable as a trait object ([#1551](https://github.com/asciidoc-rs/asciidoc-parser/pull/1551))
* [**breaking**] Pass inline nodes to render_styled, render_stem and render_anchor ([#1535](https://github.com/asciidoc-rs/asciidoc-parser/pull/1535))
* [**breaking**] Mark all-public-field structs as #[non_exhaustive] (close #1447) ([#1531](https://github.com/asciidoc-rs/asciidoc-parser/pull/1531))
* [**breaking**] Pass a context struct to IncludeFileHandler and DocinfoFileHandler ([#1532](https://github.com/asciidoc-rs/asciidoc-parser/pull/1532))
* [**breaking**] Make public accessor naming consistent (close #1455) ([#1533](https://github.com/asciidoc-rs/asciidoc-parser/pull/1533))
* [**breaking**] Seal the `IsBlock` trait ([#1529](https://github.com/asciidoc-rs/asciidoc-parser/pull/1529))
* Add missing standard derives and Parser config getters ([#1534](https://github.com/asciidoc-rs/asciidoc-parser/pull/1534))
* [**breaking**] Rename public types whose names collide across modules (close #1454) ([#1528](https://github.com/asciidoc-rs/asciidoc-parser/pull/1528))
* [**breaking**] Make `CowStr` opaque (close #1501) ([#1526](https://github.com/asciidoc-rs/asciidoc-parser/pull/1526))
* [**breaking**] Drop the parser argument from render_with and resolve_references ([#1525](https://github.com/asciidoc-rs/asciidoc-parser/pull/1525))
* [**breaking**] Make `Parser` `Send` and require `Send + Sync` handlers ([#1513](https://github.com/asciidoc-rs/asciidoc-parser/pull/1513))
* Implement Display and Error for StringTooLongError ([#1520](https://github.com/asciidoc-rs/asciidoc-parser/pull/1520))
* [**breaking**] Mark public enums likely to grow as `#[non_exhaustive]` ([#1503](https://github.com/asciidoc-rs/asciidoc-parser/pull/1503))
* Give HtmlInlineRenderer a constructor
* [**breaking**] Remove the unused lifetime parameter from `Document` ([#1486](https://github.com/asciidoc-rs/asciidoc-parser/pull/1486))

### Documented

* Add runnable examples to the main entry points ([#1552](https://github.com/asciidoc-rs/asciidoc-parser/pull/1552))
* Correct RenderContext::has_attribute doc comment ([#1542](https://github.com/asciidoc-rs/asciidoc-parser/pull/1542))
* Correct when `Content` retains its render attributes ([#1521](https://github.com/asciidoc-rs/asciidoc-parser/pull/1521))
* Remove internal details from public API docs ([#1508](https://github.com/asciidoc-rs/asciidoc-parser/pull/1508))

### Fixed

* Read a section title before any block style above it ([#1565](https://github.com/asciidoc-rs/asciidoc-parser/pull/1565))
* Read styled verbatim paragraphs before list and other block starts ([#1563](https://github.com/asciidoc-rs/asciidoc-parser/pull/1563))
* Index footnotes by ID so named-footnote lookup is constant time ([#1553](https://github.com/asciidoc-rs/asciidoc-parser/pull/1553))
* Recognize passthroughs in filtered content ([#1559](https://github.com/asciidoc-rs/asciidoc-parser/pull/1559))
* Split `role=` values on any HTML whitespace, not just spaces ([#1555](https://github.com/asciidoc-rs/asciidoc-parser/pull/1555))
* Select include tags in linear time for many names ([#1556](https://github.com/asciidoc-rs/asciidoc-parser/pull/1556))
* Bound total attribute expansion per document ([#1547](https://github.com/asciidoc-rs/asciidoc-parser/pull/1547))
* Make a level dense with passthroughs parse in linear time ([#1544](https://github.com/asciidoc-rs/asciidoc-parser/pull/1544))
* Make dense xref shorthands linear ([#1543](https://github.com/asciidoc-rs/asciidoc-parser/pull/1543))
* Treat a bracketed line that cannot start an attribute list as text ([#1545](https://github.com/asciidoc-rs/asciidoc-parser/pull/1545))
* Make dense quoted text and macro rebuilds linear ([#1541](https://github.com/asciidoc-rs/asciidoc-parser/pull/1541))
* Treat a line starting with an inline anchor as paragraph text ([#1538](https://github.com/asciidoc-rs/asciidoc-parser/pull/1538))
* Keep unclosed quote marks from making the quotes step quadratic ([#1539](https://github.com/asciidoc-rs/asciidoc-parser/pull/1539))
* Make dense character replacements linear (close #1462) ([#1537](https://github.com/asciidoc-rs/asciidoc-parser/pull/1537))
* Share attribute-table snapshots structurally to stop quadratic memory growth ([#1536](https://github.com/asciidoc-rs/asciidoc-parser/pull/1536))
* Cap nested passthrough builds and document inline depth bounds ([#1530](https://github.com/asciidoc-rs/asciidoc-parser/pull/1530))
* Cap attribute values by default in Safe and Server modes (close #1464) ([#1540](https://github.com/asciidoc-rs/asciidoc-parser/pull/1540))
* Detect source blocks in test renderer from the resolved style ([#1524](https://github.com/asciidoc-rs/asciidoc-parser/pull/1524))
* [**breaking**] Stop tying accessor receivers to the source lifetime ([#1519](https://github.com/asciidoc-rs/asciidoc-parser/pull/1519))
* Deflake timing tests and keep invalid anchor lines in paragraphs ([#1523](https://github.com/asciidoc-rs/asciidoc-parser/pull/1523))
* Honor the nowrap option and prewrap attribute on verbatim blocks ([#1517](https://github.com/asciidoc-rs/asciidoc-parser/pull/1517))
* Reduce per-block memory overhead ([#1512](https://github.com/asciidoc-rs/asciidoc-parser/pull/1512))
* Render listing block captions in the test HTML renderer ([#1516](https://github.com/asciidoc-rs/asciidoc-parser/pull/1516))
* Make `AsciiDocCell` opaque and stop leaking `self_cell` types ([#1509](https://github.com/asciidoc-rs/asciidoc-parser/pull/1509))
* Require both blocks from the combined parse in the metadata-scan test
* Make the metadata-scan timing test independent of machine speed
* Ship LICENSE-MIT and LICENSE-APACHE in the published crate ([#1507](https://github.com/asciidoc-rs/asciidoc-parser/pull/1507))
* Roll back anchors registered while looking ahead
* Evaluate counters and footnotes once when looking ahead in lists
* Number out-of-sequence sections by nesting depth, not heading level ([#1495](https://github.com/asciidoc-rs/asciidoc-parser/pull/1495))
* Include positional and quoted roles in `Styled::roles` ([#1490](https://github.com/asciidoc-rs/asciidoc-parser/pull/1490))
* Number sections in an AsciiDoc cell independently of the parent ([#1493](https://github.com/asciidoc-rs/asciidoc-parser/pull/1493))
* [**breaking**] Number special sections only when `sectnums` is `all` ([#1491](https://github.com/asciidoc-rs/asciidoc-parser/pull/1491))
* Preserve document-relative spans during header substitution ([#1489](https://github.com/asciidoc-rs/asciidoc-parser/pull/1489))
* Clamp a table's column count to bound memory use ([#1487](https://github.com/asciidoc-rs/asciidoc-parser/pull/1487))
* Bound total include expansion with a budget and recursion check ([#1484](https://github.com/asciidoc-rs/asciidoc-parser/pull/1484))
* Read link schemes as a browser does and check xref destinations ([#1483](https://github.com/asciidoc-rs/asciidoc-parser/pull/1483))
* Clamp include indent and tabsize widths to prevent allocation abort ([#1482](https://github.com/asciidoc-rs/asciidoc-parser/pull/1482))
* Make allow-uri-read and the safe-mode-* flags API-only ([#1481](https://github.com/asciidoc-rs/asciidoc-parser/pull/1481))

### Other

* Merge pull request #1515 from asciidoc-rs/claude/flaky-metadata-scan-test
* Merge pull request #1510 from asciidoc-rs/claude/friendly-gauss-gsgug4
* Merge remote-tracking branch 'origin/main' into claude/flaky-metadata-scan-test
* Merge pull request #1511 from asciidoc-rs/claude/clever-albattani-58v3xc

## [0.31.3](https://github.com/asciidoc-rs/asciidoc-parser/compare/v0.31.2...v0.31.3)
_15 December 2026_

### Added

* Expose the document title's inline tree ([#1419](https://github.com/asciidoc-rs/asciidoc-parser/pull/1419))
* Expose the section title's inline tree ([#1418](https://github.com/asciidoc-rs/asciidoc-parser/pull/1418))

### Fixed

* Parse long runs of dangling block attribute lines in linear time ([#1439](https://github.com/asciidoc-rs/asciidoc-parser/pull/1439))
* Carry block metadata past an attribute entry to its block ([#1438](https://github.com/asciidoc-rs/asciidoc-parser/pull/1438))
* End a nested list at blank-separated block metadata ([#1437](https://github.com/asciidoc-rs/asciidoc-parser/pull/1437))
* Carry block metadata across a comment to the block below it ([#1436](https://github.com/asciidoc-rs/asciidoc-parser/pull/1436))
* End an attached admonition or quote at the next list item ([#1435](https://github.com/asciidoc-rs/asciidoc-parser/pull/1435))
* Keep text that starts with // after a list marker or admonition label ([#1434](https://github.com/asciidoc-rs/asciidoc-parser/pull/1434))
* Don't let a comment line absorb the block below it ([#1433](https://github.com/asciidoc-rs/asciidoc-parser/pull/1433))
* Nest a new list that follows a nested list and a blank line ([#1423](https://github.com/asciidoc-rs/asciidoc-parser/pull/1423))
* Don't count an admonition over an example block as an example ([#1424](https://github.com/asciidoc-rs/asciidoc-parser/pull/1424))
* Restrict Roman-numeral list markers to i, v, and x ([#1399](https://github.com/asciidoc-rs/asciidoc-parser/pull/1399))

### Updated dependencies

* Update codspeed-criterion-compat requirement in /parser ([#1417](https://github.com/asciidoc-rs/asciidoc-parser/pull/1417))

## [0.31.2](https://github.com/asciidoc-rs/asciidoc-parser/compare/v0.31.1...v0.31.2)
_13 September 2026_

### Fixed

* Stop a panic on a spaced em dash between spans in a wrapped list item ([#1396](https://github.com/asciidoc-rs/asciidoc-parser/pull/1396))

## [0.31.1](https://github.com/asciidoc-rs/asciidoc-parser/compare/v0.31.0...v0.31.1)
_06 September 2026_

### Added

* Add blanket Rc<T> impls for the file-handler traits ([#1391](https://github.com/asciidoc-rs/asciidoc-parser/pull/1391))

## [0.31.0](https://github.com/asciidoc-rs/asciidoc-parser/compare/v0.30.0...v0.31.0)
_06 September 2026_

### Added

* [**breaking**] Replace inline text substitution with a structured inline AST ([#1059](https://github.com/asciidoc-rs/asciidoc-parser/pull/1059))

### Fixed

* Freeze a forward xref in a title when an auto-id section demands it ([#1389](https://github.com/asciidoc-rs/asciidoc-parser/pull/1389))
* Render a whole-content concealed index-term shorthand as empty ([#1388](https://github.com/asciidoc-rs/asciidoc-parser/pull/1388))
* Register a document title's anchor/image/link once, not per rebuild ([#1387](https://github.com/asciidoc-rs/asciidoc-parser/pull/1387))

### Breaking changes

Replacing the string-substitution inline pipeline with a structured inline AST ([#1059](https://github.com/asciidoc-rs/asciidoc-parser/pull/1059)) leaves rendered HTML output unchanged (verified against the frozen golden-HTML corpus described in `parser/snapshots/README.md`), but reshapes the public rendering surface. Downstream code updates as follows:

* **`Content` rendering accessors** — `Content::rendered()` is renamed to `Content::rendered_html()` (same `&'src str` return type; only the name changed). `Content` also gains two new accessors: `inlines()`, which exposes the parsed `&[InlineNode]` tree directly, and `render_with()`, which renders with an explicit `&dyn InlineRenderer` without going through a `Parser`.
* **`InlineSubstitutionRenderer` renamed to `InlineRenderer`** — `HtmlSubstitutionRenderer` is now `HtmlInlineRenderer`, and `Parser::with_inline_substitution_renderer()` is now `Parser::with_inline_renderer()`. Every render method that used to take a `*RenderParams` struct built from already-rendered strings (`ImageRenderParams`, `IconRenderParams`, `LinkRenderParams`, `CalloutRenderParams`, `IndexTermRenderParams`, `MenuRenderParams`, `FootnoteRenderParams` — all removed) now takes the corresponding inline-AST node instead (`&Image`, `&Callout`, `&Ref` + link text, `&IndexTerm` + visible term, `&Footnote`, or, for `render_menu`, the menu/submenus/menuitem fields as separate arguments), plus an explicit `&RenderContext` where the node itself doesn't carry one. `render_quoted_substitution` is renamed to `render_styled`, and its `attrlist: Option<Attrlist<'_>>` parameter becomes a non-optional `&Attrlist<'_>`. `render_keyboard`'s `keys: &[String]` becomes `&[CowStr<'_>]`. `XrefRenderParams` is unchanged in shape. A custom `InlineSubstitutionRenderer` implementation needs its trait name, method names, and method signatures updated to match `InlineRenderer`; every method's default behavior continues to produce the same output as before.

## [0.30.0](https://github.com/asciidoc-rs/asciidoc-parser/compare/v0.29.20...v0.30.0)
_24 August 2026_

### Added

* [**breaking**] Hand a renderer a `RenderContext` instead of the live `Parser` ([#1265](https://github.com/asciidoc-rs/asciidoc-parser/pull/1265))

### Fixed

* Escape sentinel codepoints a document types itself ([#1275](https://github.com/asciidoc-rs/asciidoc-parser/pull/1275))
* Report a whitespace-only shorthand name and drop it ([#1274](https://github.com/asciidoc-rs/asciidoc-parser/pull/1274))
* Terminate the parse for a line holding only a control character ([#1271](https://github.com/asciidoc-rs/asciidoc-parser/pull/1271))
* Don't abort a debug build on two block attribute lines with empty shorthand names ([#1270](https://github.com/asciidoc-rs/asciidoc-parser/pull/1270))
* Don't panic on an inline image macro with no target ([#1269](https://github.com/asciidoc-rs/asciidoc-parser/pull/1269))

### Other

* Share a snapshot's counter table by Arc rather than copying it ([#1264](https://github.com/asciidoc-rs/asciidoc-parser/pull/1264))

## [0.29.20](https://github.com/asciidoc-rs/asciidoc-parser/compare/v0.29.19...v0.29.20)
_23 August 2026_

### Documented

* Use spaced em dashes for parenthetical asides ([#1193](https://github.com/asciidoc-rs/asciidoc-parser/pull/1193))

### Fixed

* Expand an attribute reference in a quote-delimited inline role ([#1254](https://github.com/asciidoc-rs/asciidoc-parser/pull/1254))

### Other

* Pin take_line's newline scan to memchr ([#1201](https://github.com/asciidoc-rs/asciidoc-parser/pull/1201))

## [0.29.19](https://github.com/asciidoc-rs/asciidoc-parser/compare/v0.29.18...v0.29.19)
_09 August 2026_

### Fixed

* Don't join a first-level include's recorded name against the primary document's own directory ([#1158](https://github.com/asciidoc-rs/asciidoc-parser/pull/1158))

## [0.29.18](https://github.com/asciidoc-rs/asciidoc-parser/compare/v0.29.17...v0.29.18)
_09 August 2026_

### Fixed

* Expose the canonical notitle/showtitle resolution as a public API ([#1155](https://github.com/asciidoc-rs/asciidoc-parser/pull/1155))

## [0.29.17](https://github.com/asciidoc-rs/asciidoc-parser/compare/v0.29.16...v0.29.17)
_09 August 2026_

### Fixed

* Preserve an absolute container's root when joining a nested include path ([#1149](https://github.com/asciidoc-rs/asciidoc-parser/pull/1149))
* Mirror the notitle/showtitle toggle for a hard API unset, unlocked ([#1151](https://github.com/asciidoc-rs/asciidoc-parser/pull/1151))

## [0.29.16](https://github.com/asciidoc-rs/asciidoc-parser/compare/v0.29.15...v0.29.16)
_08 August 2026_

### Fixed

* Resolve nested includes relative to their own containing file ([#1146](https://github.com/asciidoc-rs/asciidoc-parser/pull/1146))
* Do not let a hard API unset of showtitle veto a document notitle entry ([#1145](https://github.com/asciidoc-rs/asciidoc-parser/pull/1145))

## [0.29.15](https://github.com/asciidoc-rs/asciidoc-parser/compare/v0.29.14...v0.29.15)
_08 August 2026_

### Fixed

* Union docinfo/docinfo2 scopes and veto conflicting notitle writes ([#1141](https://github.com/asciidoc-rs/asciidoc-parser/pull/1141))
* Do not warn for a doctitle attribute reference resolved later in the header ([#1134](https://github.com/asciidoc-rs/asciidoc-parser/pull/1134))

### Other

* Leave revdate unset when the revision line's date field is empty ([#1133](https://github.com/asciidoc-rs/asciidoc-parser/pull/1133))

## [0.29.14](https://github.com/asciidoc-rs/asciidoc-parser/compare/v0.29.13...v0.29.14)
_08 August 2026_

### Fixed

* Apply full title substitution to document title; add sanitized doctitle accessor ([#1126](https://github.com/asciidoc-rs/asciidoc-parser/pull/1126))
* Recognize docinfo1/docinfo2 and honor full docinfosubs step list ([#1128](https://github.com/asciidoc-rs/asciidoc-parser/pull/1128))
* Respect API attribute locks for title-separator and notitle/showtitle ([#1127](https://github.com/asciidoc-rs/asciidoc-parser/pull/1127))
* Trim whitespace around block anchor reftext after the comma ([#1112](https://github.com/asciidoc-rs/asciidoc-parser/pull/1112))

### Other

* Register block image:: macro targets in the document catalog ([#1131](https://github.com/asciidoc-rs/asciidoc-parser/pull/1131))
* Treat explicitly-unset attributes as missing for attribute-missing ([#1129](https://github.com/asciidoc-rs/asciidoc-parser/pull/1129))

## [0.29.13](https://github.com/asciidoc-rs/asciidoc-parser/compare/v0.29.12...v0.29.13)
_07 August 2026_

### Fixed

* Honor an explicitly-set docname attribute in Parser::docname() ([#1107](https://github.com/asciidoc-rs/asciidoc-parser/pull/1107))

## [0.29.12](https://github.com/asciidoc-rs/asciidoc-parser/compare/v0.29.11...v0.29.12)
_07 August 2026_

### Fixed

* Honor a cell-body sectnumlevels assignment in an AsciiDoc table cell ([#1102](https://github.com/asciidoc-rs/asciidoc-parser/pull/1102))
* Hide AsciiDoc table cell doctitle by default (embedded semantics) ([#1101](https://github.com/asciidoc-rs/asciidoc-parser/pull/1101))
* Process an include:: directive in a single-line conditional's brackets ([#1098](https://github.com/asciidoc-rs/asciidoc-parser/pull/1098))

## [0.29.11](https://github.com/asciidoc-rs/asciidoc-parser/compare/v0.29.10...v0.29.11)
_05 August 2026_

### Fixed

* Reject block-image macro when target has leading or trailing whitespace ([#1094](https://github.com/asciidoc-rs/asciidoc-parser/pull/1094))

## [0.29.10](https://github.com/asciidoc-rs/asciidoc-parser/compare/v0.29.9...v0.29.10)
_03 August 2026_

### Added

* Add raw (pre-substitution) author name/email accessors ([#1081](https://github.com/asciidoc-rs/asciidoc-parser/pull/1081))
* Expose Parser::apply_substitutions to run a substitution group on a string ([#1079](https://github.com/asciidoc-rs/asciidoc-parser/pull/1079))

## [0.29.9](https://github.com/asciidoc-rs/asciidoc-parser/compare/v0.29.8...v0.29.9)
_03 August 2026_

### Fixed

* Surface the bibliography style propagated to child unordered lists ([#1071](https://github.com/asciidoc-rs/asciidoc-parser/pull/1071))
* Apply the header substitution group to implicit author-line names consistently ([#1072](https://github.com/asciidoc-rs/asciidoc-parser/pull/1072))
* Apply post-replacement line break to a trailing ` +` at end of content ([#1069](https://github.com/asciidoc-rs/asciidoc-parser/pull/1069))

## [0.29.8](https://github.com/asciidoc-rs/asciidoc-parser/compare/v0.29.7...v0.29.8)
_02 August 2026_

### Fixed

* Propagate column alignment to header cells ([#1062](https://github.com/asciidoc-rs/asciidoc-parser/pull/1062))

## [0.29.7](https://github.com/asciidoc-rs/asciidoc-parser/compare/v0.29.6...v0.29.7)
_02 August 2026_

### Documented

* Add asciidoc.rs wordmark banner to README ([#1050](https://github.com/asciidoc-rs/asciidoc-parser/pull/1050))

### Fixed

* Apply the normal substitution group to description-list terms ([#1054](https://github.com/asciidoc-rs/asciidoc-parser/pull/1054))
* Nest a list indented under a second-level description term ([#1055](https://github.com/asciidoc-rs/asciidoc-parser/pull/1055))
* Preserve empty ({empty}) list-item principal text as a signal ([#1056](https://github.com/asciidoc-rs/asciidoc-parser/pull/1056))

## [0.29.6](https://github.com/asciidoc-rs/asciidoc-parser/compare/v0.29.5...v0.29.6)
_02 August 2026_

### Added

* Expose WarningType::severity as a public accessor ([#1044](https://github.com/asciidoc-rs/asciidoc-parser/pull/1044))

### Fixed

* Model a demoted level-0 title as a sect0 section ([#1047](https://github.com/asciidoc-rs/asciidoc-parser/pull/1047))
* Anchor the unknown-block-style diagnostic at the block delimiter ([#1045](https://github.com/asciidoc-rs/asciidoc-parser/pull/1045))

## [0.29.5](https://github.com/asciidoc-rs/asciidoc-parser/compare/v0.29.4...v0.29.5)
_01 August 2026_

### Added

* Record a debug-severity diagnostic for an unknown block style ([#1040](https://github.com/asciidoc-rs/asciidoc-parser/pull/1040))

### Fixed

* Demote the document title when block metadata precedes it ([#1038](https://github.com/asciidoc-rs/asciidoc-parser/pull/1038))

## [0.29.4](https://github.com/asciidoc-rs/asciidoc-parser/compare/v0.29.3...v0.29.4)
_01 August 2026_

### Fixed

* Strip a trailing `@` soft-set modifier from an API attribute value ([#1034](https://github.com/asciidoc-rs/asciidoc-parser/pull/1034))

## [0.29.3](https://github.com/asciidoc-rs/asciidoc-parser/compare/v0.29.2...v0.29.3)
_01 August 2026_

### Fixed

* Set the combined `authors` attribute from a single `:author:` entry ([#1032](https://github.com/asciidoc-rs/asciidoc-parser/pull/1032))
* Treat a section heading inside a delimited block as literal content ([#1030](https://github.com/asciidoc-rs/asciidoc-parser/pull/1030))
* Coerce a leveloffset-shifted level-0 heading to the document title ([#1028](https://github.com/asciidoc-rs/asciidoc-parser/pull/1028))
* Ignore an empty block anchor `[[]]` instead of rendering it literally ([#1026](https://github.com/asciidoc-rs/asciidoc-parser/pull/1026))
* Recognize a block title above the document title as document metadata ([#1029](https://github.com/asciidoc-rs/asciidoc-parser/pull/1029))

## [0.29.2](https://github.com/asciidoc-rs/asciidoc-parser/compare/v0.29.1...v0.29.2)
_01 August 2026_

### Added

* Add IncludeResolution::NotDecodable for a found-but-undecodable include ([#1021](https://github.com/asciidoc-rs/asciidoc-parser/pull/1021))

### Fixed

* Warn when a special section that doesn't support subsections contains a nested section ([#1017](https://github.com/asciidoc-rs/asciidoc-parser/pull/1017))
* Treat a `[float]`/`[discrete]` level-0 (`=`) heading as a discrete heading ([#1018](https://github.com/asciidoc-rs/asciidoc-parser/pull/1018))
* Reflect an indexed :author_N: override in the combined authors string ([#1016](https://github.com/asciidoc-rs/asciidoc-parser/pull/1016))

## [0.29.1](https://github.com/asciidoc-rs/asciidoc-parser/compare/v0.29.0...v0.29.1)
_31 July 2026_

### Added

* Expose the inline passthrough collection on a block's content ([#1008](https://github.com/asciidoc-rs/asciidoc-parser/pull/1008))

### Fixed

* Run :author: attribute value through substitutions before name partitioning ([#1009](https://github.com/asciidoc-rs/asciidoc-parser/pull/1009))
* Emit a diagnostic for lines dropped under attribute-missing=drop-line ([#1012](https://github.com/asciidoc-rs/asciidoc-parser/pull/1012))
* Populate combined `authors` and `author_1` attributes from the implicit author line ([#1007](https://github.com/asciidoc-rs/asciidoc-parser/pull/1007))
* Reconcile an explicit `:authors:` entry against the implicit author line ([#1006](https://github.com/asciidoc-rs/asciidoc-parser/pull/1006))

## [0.29.0](https://github.com/asciidoc-rs/asciidoc-parser/compare/v0.28.1...v0.29.0)
_30 July 2026_

### Added

* [**breaking**] Distinguish an unreadable include file from a missing one ([#999](https://github.com/asciidoc-rs/asciidoc-parser/pull/999))

### Breaking changes

* **`IncludeFileHandler`** ([#999](https://github.com/asciidoc-rs/asciidoc-parser/pull/999)) — `IncludeFileHandler::resolve_target` now returns the new `IncludeResolution` enum instead of `Option<IncludeContent>`, so a handler can signal *why* resolution failed. A file that exists but cannot be read (e.g. a permission error) now reports the new `WarningType::IncludeFileNotReadable` warning, matching Asciidoctor's `include file not readable`, rather than being conflated with a missing file. To migrate an `IncludeFileHandler` implementation: map what was `Some(content)` to `IncludeResolution::Found(content)` (or `content.into()`, via the provided `From<IncludeContent>` conversion), and what was `None` to `IncludeResolution::NotFound`; a handler that reads from the filesystem should additionally return `IncludeResolution::NotReadable` when the file exists but the read fails (e.g. distinguish `io::ErrorKind::NotFound` from other IO errors). The rendered `Unresolved directive` replacement and the `opts=optional` short-circuit are unchanged for both failure reasons — only the emitted warning differs. `IncludeResolution` is `#[non_exhaustive]`, leaving room for future reasons.

## [0.28.1](https://github.com/asciidoc-rs/asciidoc-parser/compare/v0.28.0...v0.28.1)
_29 July 2026_

### Fixed

* Keep block metadata attached when a comment sits directly above it ([#996](https://github.com/asciidoc-rs/asciidoc-parser/pull/996))

## [0.28.0](https://github.com/asciidoc-rs/asciidoc-parser/compare/v0.27.4...v0.28.0)
_29 July 2026_

### Fixed

* Mirror Asciidoctor TOC position normalization ([#993](https://github.com/asciidoc-rs/asciidoc-parser/pull/993))

## [0.27.4](https://github.com/asciidoc-rs/asciidoc-parser/compare/v0.27.3...v0.27.4)
_27 July 2026_

### Fixed

* Unlock an API-enabled `numbered` so a body toggle still applies ([#990](https://github.com/asciidoc-rs/asciidoc-parser/pull/990))

## [0.27.3](https://github.com/asciidoc-rs/asciidoc-parser/compare/v0.27.2...v0.27.3)
_27 July 2026_

### Added

* Expose an AsciiDoc table cell's own footnotes ([#977](https://github.com/asciidoc-rs/asciidoc-parser/pull/977))

### Fixed

* Tokenize a run of `+` around a passthrough like Asciidoctor ([#988](https://github.com/asciidoc-rs/asciidoc-parser/pull/988))
* Preserve a quoted role on an inline passthrough span ([#973](https://github.com/asciidoc-rs/asciidoc-parser/pull/973)) ([#978](https://github.com/asciidoc-rs/asciidoc-parser/pull/978))
* Honor an empty document `caption` attribute to suppress a block's caption ([#984](https://github.com/asciidoc-rs/asciidoc-parser/pull/984))
* Fall back to link macro for remote include under non-secure safe mode ([#985](https://github.com/asciidoc-rs/asciidoc-parser/pull/985))
* Parse the `toc::[]` block macro as a `toc`-context block ([#986](https://github.com/asciidoc-rs/asciidoc-parser/pull/986))
* Honor API-supplied `hardbreaks` document attribute for line breaks ([#976](https://github.com/asciidoc-rs/asciidoc-parser/pull/976))

## [0.27.2](https://github.com/asciidoc-rs/asciidoc-parser/compare/v0.27.1...v0.27.2)
_26 July 2026_

### Fixed

* Resolve cross-references to the document title (issues #965, #968) ([#970](https://github.com/asciidoc-rs/asciidoc-parser/pull/970))
* Report `floating_title` context for discrete headings ([#967](https://github.com/asciidoc-rs/asciidoc-parser/pull/967))

## [0.27.1](https://github.com/asciidoc-rs/asciidoc-parser/compare/v0.27.0...v0.27.1)
_25 July 2026_

### Fixed

* Unescape `\{` and `\}` in attribute reference substitution ([#963](https://github.com/asciidoc-rs/asciidoc-parser/pull/963))
* Recognize block title with a leading period (`..name`) ([#958](https://github.com/asciidoc-rs/asciidoc-parser/pull/958))

## [0.27.0](https://github.com/asciidoc-rs/asciidoc-parser/compare/v0.26.0...v0.27.0)
_25 July 2026_

### Added

* [**breaking**] Derive Hash on the public AST/output types; mark Warning non_exhaustive ([#940](https://github.com/asciidoc-rs/asciidoc-parser/pull/940))

### Fixed

* Capture block metadata on list items instead of dropping it ([#954](https://github.com/asciidoc-rs/asciidoc-parser/pull/954))

### Other

* Replace Span::take_ident with spec-grounded take_block_macro_name ([#953](https://github.com/asciidoc-rs/asciidoc-parser/pull/953))

## [0.26.0](https://github.com/asciidoc-rs/asciidoc-parser/compare/v0.25.0...v0.26.0)
_24 July 2026_

### Added

* Let a custom InlineSubstitutionRenderer override only what differs (close #896) ([#933](https://github.com/asciidoc-rs/asciidoc-parser/pull/933))
* [**breaking**] Replace IsBlock::nested_blocks with a complete child_blocks API (close #894) ([#930](https://github.com/asciidoc-rs/asciidoc-parser/pull/930))
* Map preprocessed spans back to origin file, line, column, and fidelity ([#917](https://github.com/asciidoc-rs/asciidoc-parser/pull/917))

### Documented

* Complete the truncated doc comment on `LookaheadReplacer` (close #906) ([#925](https://github.com/asciidoc-rs/asciidoc-parser/pull/925))
* Document that untrusted AsciiDoc output requires HTML sanitization (close #889) ([#920](https://github.com/asciidoc-rs/asciidoc-parser/pull/920))
* Normalize comment and doc prose style across the codebase ([#915](https://github.com/asciidoc-rs/asciidoc-parser/pull/915))
* Correct SafeMode Safe/Server docstrings to match enforced protection (close #890) ([#913](https://github.com/asciidoc-rs/asciidoc-parser/pull/913))

### Fixed

* Emit document warnings in source order (close #901) ([#932](https://github.com/asciidoc-rs/asciidoc-parser/pull/932))
* Repair stale nested_blocks() call left by concurrent PR landing ([#936](https://github.com/asciidoc-rs/asciidoc-parser/pull/936))
* Reject a dangerous image/icon target promoted to an href via link=self (close #919) ([#927](https://github.com/asciidoc-rs/asciidoc-parser/pull/927))
* Enforce SourceMap append ordering with a debug assertion (close #903) ([#931](https://github.com/asciidoc-rs/asciidoc-parser/pull/931))
* Make catalog ID iteration deterministic across process runs (close #899) ([#926](https://github.com/asciidoc-rs/asciidoc-parser/pull/926))
* Reduce allocations in the inline substitution pipeline (close #905) ([#924](https://github.com/asciidoc-rs/asciidoc-parser/pull/924))
* Fall back to an empty span instead of the whole span on out-of-bounds slice (close #902) ([#923](https://github.com/asciidoc-rs/asciidoc-parser/pull/923))
* Escape href/target/icon attributes and reject script URIs in link macro (close #888) ([#911](https://github.com/asciidoc-rs/asciidoc-parser/pull/911))
* Strip a leading UTF-8 BOM before parsing (close #900) ([#918](https://github.com/asciidoc-rs/asciidoc-parser/pull/918))
* Cap block nesting depth to prevent stack overflow on untrusted input (close #885) ([#910](https://github.com/asciidoc-rs/asciidoc-parser/pull/910))
* Reset document attribute values between parses on a reused Parser (close #893) ([#909](https://github.com/asciidoc-rs/asciidoc-parser/pull/909))
* Honor char boundary when skipping constrained-monospace look-ahead (close #887) ([#912](https://github.com/asciidoc-rs/asciidoc-parser/pull/912))
* Avoid O(n²) parse time on many repeated block delimiters (close #886) ([#914](https://github.com/asciidoc-rs/asciidoc-parser/pull/914))

### Other

* [**breaking**] Make PathResolver a trait with a with_path_resolver builder (close #898) ([#934](https://github.com/asciidoc-rs/asciidoc-parser/pull/934))
* Give the `link:` prefix its own bracket-required INLINE_LINK branch (close #908) ([#928](https://github.com/asciidoc-rs/asciidoc-parser/pull/928))
* [**breaking**] Polish public rendering API ahead of 1.0 (close #897) ([#929](https://github.com/asciidoc-rs/asciidoc-parser/pull/929))
* Avoid per-cell String allocations when locking attributes in AsciiDoc table cells (close #904) ([#922](https://github.com/asciidoc-rs/asciidoc-parser/pull/922))

### Breaking changes

This release settles several pre-1.0 public-API commitments. Each is a source-level rename or reshape of the extension surface; the parser's behavior is unchanged. Downstream code updates as follows:

* **Block traversal** ([#930](https://github.com/asciidoc-rs/asciidoc-parser/pull/930)) — `IsBlock::nested_blocks()` is removed. Use `FindBlocks::child_blocks()` on `Document`/`Block` (or the inherent `child_blocks()` on a concrete block type) as the single, discoverable direct-children accessor. Unlike the old method it is blockquote-complete, and — like `descendant_blocks()` — it does not descend into AsciiDoc table cells unless you opt in with `BlockSelector::traverse_documents`. It returns the new opaque `ChildBlocks` iterator. The internal write-back hook `IsBlock::nested_blocks_mut()` is renamed to `child_blocks_mut()`. Several public iterators — `Document::warnings()`, `AuthorLine::authors()`, `Header::attributes()` / `Header::comments()`, and `Attrlist::attributes()` — no longer leak `std::slice::Iter<…>` in their signatures; they now return named opaque iterator types that remain `ExactSizeIterator` + `DoubleEndedIterator` (so `.len()` and reverse iteration keep working). Only code that named the old `std::slice::Iter` return type explicitly needs to change.
* **`PathResolver`** ([#934](https://github.com/asciidoc-rs/asciidoc-parser/pull/934)) — `PathResolver` is now a trait, matching the crate's other `Rc<dyn …>` handler seams, so a host can override path/URL resolution. The former concrete struct is now `DefaultPathResolver` (behavior unchanged); replace `PathResolver::default()` or `PathResolver { file_separator }` with `DefaultPathResolver`. `Parser::path_resolver` is no longer a public field — configure a custom resolver via the new `Parser::with_path_resolver(...)` builder, consistent with `with_image_file_handler` and the rest.
* **Rendering API** ([#929](https://github.com/asciidoc-rs/asciidoc-parser/pull/929)) — the misspelled trait method `InlineSubstitutionRenderer::render_quoted_substitition` is renamed to `render_quoted_substitution`; every implementor must update the method name. The single-variant `LinkRenderType` enum and the `LinkRenderParams::type_` field it backed are removed (the field carried no information; a link-type distinction can be reintroduced deliberately later). `LinkRenderParams::window` changes from `Option<&'static str>` to `Option<&'a str>` to match `XrefRenderParams::window` — a pure signature change, since the only value ever passed is the `"_blank"` literal.
* **`SourceMap`** ([#917](https://github.com/asciidoc-rs/asciidoc-parser/pull/917)) — `SourceMap` changed from a tuple struct (`SourceMap(pub Vec<(usize, SourceLine)>)`) to a plain struct with private fields, to hold the new interned-origin representation behind the added `origin_at`/`origin_of` lookups. It is obtained from `Document`, not constructed directly, and `original_file_and_line()` and `SourceLine` are unchanged; only code that built a `SourceMap` struct literal or read its `.0` field needs to update.

## [0.25.0](https://github.com/asciidoc-rs/asciidoc-parser/compare/v0.24.0...v0.25.0)
_23 July 2026_

### Added

* Populate the document catalog's link registry (close #335) ([#872](https://github.com/asciidoc-rs/asciidoc-parser/pull/872))

### Fixed

* Verify link attrlist enclosure rule for invalid attribute names (close #871) ([#883](https://github.com/asciidoc-rs/asciidoc-parser/pull/883))
* Expand tabs from `tabsize` independently of `indent` on included content (close #877) ([#881](https://github.com/asciidoc-rs/asciidoc-parser/pull/881))
* Match Asciidoctor's first-delimiter rule for mixed ifdef/ifndef combinators (close #866) ([#868](https://github.com/asciidoc-rs/asciidoc-parser/pull/868))

### Other

* Verify document-title & lines= selection for includes with leading blank lines (close #876) ([#882](https://github.com/asciidoc-rs/asciidoc-parser/pull/882))
* *(warnings)* [**breaking**] Review WarningType variant names and messages (close #801) ([#880](https://github.com/asciidoc-rs/asciidoc-parser/pull/880))
* Resolve remaining to_do_verifies! blocks from the #628 sweep ([#878](https://github.com/asciidoc-rs/asciidoc-parser/pull/878))
* Cover inline-macro spec rules hidden behind non_normative! (close #865) ([#875](https://github.com/asciidoc-rs/asciidoc-parser/pull/875))

## [0.24.0](https://github.com/asciidoc-rs/asciidoc-parser/compare/v0.23.4...v0.24.0)
_23 July 2026_

### Added

* Drop YAML-style front matter when `skip-front-matter` is set (close #745) ([#848](https://github.com/asciidoc-rs/asciidoc-parser/pull/848))
* Embed images as `data-uri` and catalog image assets (close #697) ([#854](https://github.com/asciidoc-rs/asciidoc-parser/pull/854))
* Define the `user-home` intrinsic attribute (close #737) ([#843](https://github.com/asciidoc-rs/asciidoc-parser/pull/843))
* Materialize derived backend/basebackend/filetype/doctype attributes ([#738](https://github.com/asciidoc-rs/asciidoc-parser/pull/738)) ([#839](https://github.com/asciidoc-rs/asciidoc-parser/pull/839))
* Implement max-attribute-value-size limit (close #736) ([#835](https://github.com/asciidoc-rs/asciidoc-parser/pull/835))
* Define a section ID via an anchor embedded in the section title ([#751](https://github.com/asciidoc-rs/asciidoc-parser/pull/751)) ([#827](https://github.com/asciidoc-rs/asciidoc-parser/pull/827))
* Implement time-dependent document attributes (docdate/doctime/docdatetime/docyear) ([#819](https://github.com/asciidoc-rs/asciidoc-parser/pull/819))
* Resolve an inter-document xref to an included file as an internal anchor ([#808](https://github.com/asciidoc-rs/asciidoc-parser/pull/808)) ([#822](https://github.com/asciidoc-rs/asciidoc-parser/pull/822))
* Predefine the `asciidoctor-version` attribute ([#809](https://github.com/asciidoc-rs/asciidoc-parser/pull/809))
* [**breaking**] Resolve inter-document xref targets to output paths ([#773](https://github.com/asciidoc-rs/asciidoc-parser/pull/773)) ([#803](https://github.com/asciidoc-rs/asciidoc-parser/pull/803))
* Support the Markdown-style (#) document title ([#774](https://github.com/asciidoc-rs/asciidoc-parser/pull/774)) ([#796](https://github.com/asciidoc-rs/asciidoc-parser/pull/796))
* Honor `numbered`/`numbered!` as a legacy alias for `sectnums` ([#793](https://github.com/asciidoc-rs/asciidoc-parser/pull/793))
* Define a predefined `asciidoc-parser-version` attribute ([#778](https://github.com/asciidoc-rs/asciidoc-parser/pull/778)) ([#787](https://github.com/asciidoc-rs/asciidoc-parser/pull/787))
* Honor the appendix-number attribute for appendix lettering ([#789](https://github.com/asciidoc-rs/asciidoc-parser/pull/789))
* Track Asciidoctor's links_test.rb via SDD (and fix the link/xref incompatibilities it surfaces) ([#743](https://github.com/asciidoc-rs/asciidoc-parser/pull/743))
* Track Asciidoctor's sections_test.rb via SDD ([#747](https://github.com/asciidoc-rs/asciidoc-parser/pull/747))
* Track Asciidoctor's blocks_test.rb via SDD ([#767](https://github.com/asciidoc-rs/asciidoc-parser/pull/767))
* Track Asciidoctor's reader_test.rb via SDD ([#744](https://github.com/asciidoc-rs/asciidoc-parser/pull/744))

### Documented

* Mark non-`article` doctypes (incl. `manpage`) as out of scope (close #721) ([#858](https://github.com/asciidoc-rs/asciidoc-parser/pull/858))

### Fixed

* Fuse legacy `+`-continued multi-line attribute values (close #729) ([#852](https://github.com/asciidoc-rs/asciidoc-parser/pull/852))
* Formal `role=` replaces roles set via shorthand `.role` (close #732) ([#850](https://github.com/asciidoc-rs/asciidoc-parser/pull/850))
* Accept Asciidoctor `_` markdown-style thematic breaks (close #723) ([#860](https://github.com/asciidoc-rs/asciidoc-parser/pull/860))
* Derive author attributes from `:author:`/`:authors:`/`author_N` entries and set `authorcount` (close #718) ([#855](https://github.com/asciidoc-rs/asciidoc-parser/pull/855))
* Resolve attribute references case-insensitively (close #724) ([#859](https://github.com/asciidoc-rs/asciidoc-parser/pull/859))
* Do not let counters modify locked (API-set / built-in) attributes (close #725) ([#857](https://github.com/asciidoc-rs/asciidoc-parser/pull/857))
* Derive and override the doctitle from `:doctitle:`/`:title:` attribute entries (close #716) ([#853](https://github.com/asciidoc-rs/asciidoc-parser/pull/853))
* Accept Unicode word characters in attribute-entry names (close #726) ([#849](https://github.com/asciidoc-rs/asciidoc-parser/pull/849))
* Last-wins block anchors and trailing metadata transfer across comments to a following section (close #733) ([#851](https://github.com/asciidoc-rs/asciidoc-parser/pull/851))
* Warn on an unterminated `////` comment block in the document header (close #731) ([#846](https://github.com/asciidoc-rs/asciidoc-parser/pull/846))
* Reject attribute entry whose name contains or ends with a colon (close #728) ([#847](https://github.com/asciidoc-rs/asciidoc-parser/pull/847))
* Mask docdir and relativize docfile under SERVER safe mode (close #735) ([#844](https://github.com/asciidoc-rs/asciidoc-parser/pull/844))
* Materialize derived toc-position/toc-placement/toc-class attributes (close #840) ([#845](https://github.com/asciidoc-rs/asciidoc-parser/pull/845))
* Suppress preprocessor directives inside comment blocks and define the `asciidoctor` flag (close #810) ([#837](https://github.com/asciidoc-rs/asciidoc-parser/pull/837))
* Promote a level-0 heading after a comment line under an active leveloffset (close #746) ([#838](https://github.com/asciidoc-rs/asciidoc-parser/pull/838))
* Partition a 4+-part name supplied via the :author: attribute entry ([#758](https://github.com/asciidoc-rs/asciidoc-parser/pull/758)) ([#836](https://github.com/asciidoc-rs/asciidoc-parser/pull/836))
* Fold stacked block attribute lines above the document title (close #821) ([#841](https://github.com/asciidoc-rs/asciidoc-parser/pull/841))
* Emit auto-generated section id only on the heading, not the wrapper (close #734) ([#842](https://github.com/asciidoc-rs/asciidoc-parser/pull/842))
* Drop a line emptied by an unresolved reference under attribute-missing=drop (close #730) ([#831](https://github.com/asciidoc-rs/asciidoc-parser/pull/831))
* Recognize the legacy `toc2` attribute alias as a left-placed TOC (close #748) ([#829](https://github.com/asciidoc-rs/asciidoc-parser/pull/829))
* Surface a document role through Document::roles() (close #820) ([#830](https://github.com/asciidoc-rs/asciidoc-parser/pull/830))
* Accept `_`-prefixed and dotted named tokens in attribute lists (close #727) ([#834](https://github.com/asciidoc-rs/asciidoc-parser/pull/834))
* Switch toc-class default to toc2 for left/right TOC placement (close #749) ([#832](https://github.com/asciidoc-rs/asciidoc-parser/pull/832))
* Substitute attribute references in a block anchor's reftext when registering it ([#753](https://github.com/asciidoc-rs/asciidoc-parser/pull/753)) ([#828](https://github.com/asciidoc-rs/asciidoc-parser/pull/828))
* Split the implicit author line on `;` followed by space or end of line ([#757](https://github.com/asciidoc-rs/asciidoc-parser/pull/757)) ([#824](https://github.com/asciidoc-rs/asciidoc-parser/pull/824))
* Resolve soft-unset `toc-placement!` with `toc` set to macro (close #750) ([#826](https://github.com/asciidoc-rs/asciidoc-parser/pull/826))
* Condense author-line whitespace and keep angle brackets literal ([#756](https://github.com/asciidoc-rs/asciidoc-parser/pull/756)) ([#825](https://github.com/asciidoc-rs/asciidoc-parser/pull/825))
* Resolve cross-references embedded in section titles ([#770](https://github.com/asciidoc-rs/asciidoc-parser/pull/770)) ([#817](https://github.com/asciidoc-rs/asciidoc-parser/pull/817))
* Resolve revision components given as attribute references ([#759](https://github.com/asciidoc-rs/asciidoc-parser/pull/759)) ([#823](https://github.com/asciidoc-rs/asciidoc-parser/pull/823))
* Anchor footnote cross-reference warnings at the footnote ([#804](https://github.com/asciidoc-rs/asciidoc-parser/pull/804)) ([#815](https://github.com/asciidoc-rs/asciidoc-parser/pull/815))
* Do not register a bibliography anchor found in prose ([#769](https://github.com/asciidoc-rs/asciidoc-parser/pull/769)) ([#813](https://github.com/asciidoc-rs/asciidoc-parser/pull/813))
* Parse a block attribute line above the document title as document metadata ([#805](https://github.com/asciidoc-rs/asciidoc-parser/pull/805)) ([#814](https://github.com/asciidoc-rs/asciidoc-parser/pull/814))
* Recognize a URL macro preceded by a no-break space ([#768](https://github.com/asciidoc-rs/asciidoc-parser/pull/768)) ([#811](https://github.com/asciidoc-rs/asciidoc-parser/pull/811))
* Skip `////` block comments in the header before the author or revision line ([#816](https://github.com/asciidoc-rs/asciidoc-parser/pull/816))
* Sanitize attribute-entry names (close #761) ([#818](https://github.com/asciidoc-rs/asciidoc-parser/pull/818))
* Do not treat a numeric character reference as an xref path separator ([#797](https://github.com/asciidoc-rs/asciidoc-parser/pull/797))
* Apply attribute-missing policy to include directive targets ([#798](https://github.com/asciidoc-rs/asciidoc-parser/pull/798))
* Report an unresolved cross-reference as a document warning ([#772](https://github.com/asciidoc-rs/asciidoc-parser/pull/772)) ([#799](https://github.com/asciidoc-rs/asciidoc-parser/pull/799))
* Enforce max-include-depth in the preprocessor ([#792](https://github.com/asciidoc-rs/asciidoc-parser/pull/792))
* Resolve unset attribute references to empty in ifeval expressions ([#788](https://github.com/asciidoc-rs/asciidoc-parser/pull/788))
* Carry a block title above a section heading over to the section's first block ([#791](https://github.com/asciidoc-rs/asciidoc-parser/pull/791))
* Implement the abstract block style (close #783) ([#790](https://github.com/asciidoc-rs/asciidoc-parser/pull/790))
* Honor an empty `subs` list (e.g. `[subs=","]`) ([#786](https://github.com/asciidoc-rs/asciidoc-parser/pull/786))

### Other

* Cover counter deferral for a rejected metadata run above the title ([#862](https://github.com/asciidoc-rs/asciidoc-parser/pull/862))
* Remove resolved #308 reference from post_replacements titles stub ([#861](https://github.com/asciidoc-rs/asciidoc-parser/pull/861))

## [0.23.4](https://github.com/asciidoc-rs/asciidoc-parser/compare/v0.23.3...v0.23.4)
_18 July 2026_

### Added

* Track Asciidoctor's parser_test.rb via SDD ([#763](https://github.com/asciidoc-rs/asciidoc-parser/pull/763))
* Track Asciidoctor's document_test.rb via SDD ([#715](https://github.com/asciidoc-rs/asciidoc-parser/pull/715))
* Track Asciidoctor's paths_test.rb via SDD ([#755](https://github.com/asciidoc-rs/asciidoc-parser/pull/755))
* Track Asciidoctor's syntax_highlighter_test.rb via SDD ([#764](https://github.com/asciidoc-rs/asciidoc-parser/pull/764))
* Track Asciidoctor's manpage_test.rb via SDD ([#752](https://github.com/asciidoc-rs/asciidoc-parser/pull/752))
* Track Asciidoctor's preamble_test.rb via SDD ([#742](https://github.com/asciidoc-rs/asciidoc-parser/pull/742))
* Track Asciidoctor's logger_test.rb via SDD ([#741](https://github.com/asciidoc-rs/asciidoc-parser/pull/741))
* Track Asciidoctor's text_test.rb via SDD ([#739](https://github.com/asciidoc-rs/asciidoc-parser/pull/739))
* Track Asciidoctor's attributes_test.rb via SDD ([#722](https://github.com/asciidoc-rs/asciidoc-parser/pull/722))
* Track Asciidoctor's api_test.rb via SDD (and resolve authors from attributes) ([#713](https://github.com/asciidoc-rs/asciidoc-parser/pull/713))
* Track Asciidoctor's options_test.rb via SDD ([#740](https://github.com/asciidoc-rs/asciidoc-parser/pull/740))
* Track Asciidoctor's test_helper.rb via SDD ([#712](https://github.com/asciidoc-rs/asciidoc-parser/pull/712))
* Track Asciidoctor's helpers_test.rb via SDD ([#717](https://github.com/asciidoc-rs/asciidoc-parser/pull/717))
* Track Asciidoctor's invoker_test.rb via SDD ([#714](https://github.com/asciidoc-rs/asciidoc-parser/pull/714))
* Track Asciidoctor's extensions_test.rb via SDD ([#711](https://github.com/asciidoc-rs/asciidoc-parser/pull/711))
* Track Asciidoctor's converter_test.rb via SDD ([#710](https://github.com/asciidoc-rs/asciidoc-parser/pull/710))
* Track Asciidoctor's lists_test.rb via SDD ([#707](https://github.com/asciidoc-rs/asciidoc-parser/pull/707))
* Track Asciidoctor's tables_test.rb via SDD ([#706](https://github.com/asciidoc-rs/asciidoc-parser/pull/706))
* Track Asciidoctor's substitutions_test.rb via SDD ([#703](https://github.com/asciidoc-rs/asciidoc-parser/pull/703))

### Documented

* Resolve issue #146 — open blocks are delimited only by `--` (close #146) ([#702](https://github.com/asciidoc-rs/asciidoc-parser/pull/702))
* Resolve spec question on delimited block marker char matching ([#145](https://github.com/asciidoc-rs/asciidoc-parser/pull/145)) ([#700](https://github.com/asciidoc-rs/asciidoc-parser/pull/700))

### Fixed

* Warn on duplicate inline anchors ([#765](https://github.com/asciidoc-rs/asciidoc-parser/pull/765) by @pollychen-lab -- thank you!)
* Strip trailing ` +` from single-line attribute values ([#709](https://github.com/asciidoc-rs/asciidoc-parser/pull/709))
* Preserve hard line break marker in attribute entry values (close #307) ([#708](https://github.com/asciidoc-rs/asciidoc-parser/pull/708))
* Support macros nested in link/xref text (close #305) ([#704](https://github.com/asciidoc-rs/asciidoc-parser/pull/704))

## [0.23.3](https://github.com/asciidoc-rs/asciidoc-parser/compare/v0.23.2...v0.23.3)
_16 July 2026_

### Added

* Track Asciidoctor's paragraphs_test.rb via SDD ([#696](https://github.com/asciidoc-rs/asciidoc-parser/pull/696))

### Fixed

* Safe-mode handling in `InlineSubstitutionRenderer` is complete (close #277) ([#698](https://github.com/asciidoc-rs/asciidoc-parser/pull/698))

## [0.23.2](https://github.com/asciidoc-rs/asciidoc-parser/compare/v0.23.1...v0.23.2)
_15 July 2026_

### Documented

* Note extensions are not planned for 1.0 and remove #262 references ([#695](https://github.com/asciidoc-rs/asciidoc-parser/pull/695))

### Fixed

* Track Asciidoctor's attribute_list_test.rb via SDD, and fix the parser differences it surfaces ([#693](https://github.com/asciidoc-rs/asciidoc-parser/pull/693))

## [0.23.1](https://github.com/asciidoc-rs/asciidoc-parser/compare/v0.23.0...v0.23.1)
_15 July 2026_

### Added

* Render document-level `doctype: inline` ([#680](https://github.com/asciidoc-rs/asciidoc-parser/pull/680)) ([#690](https://github.com/asciidoc-rs/asciidoc-parser/pull/690))
* Render [open] styled paragraph as an open block ([#679](https://github.com/asciidoc-rs/asciidoc-parser/pull/679)) ([#688](https://github.com/asciidoc-rs/asciidoc-parser/pull/688))
* Handle unknown/custom paragraph styles ([#681](https://github.com/asciidoc-rs/asciidoc-parser/pull/681)) ([#687](https://github.com/asciidoc-rs/asciidoc-parser/pull/687))

### Fixed

* Default `relfilesuffix` to `outfilesuffix` instead of hardcoded `.html` ([#657](https://github.com/asciidoc-rs/asciidoc-parser/pull/657)) ([#689](https://github.com/asciidoc-rs/asciidoc-parser/pull/689))

### Other

* Mark multiple level-0 heading support as out of scope ([#380](https://github.com/asciidoc-rs/asciidoc-parser/pull/380)) ([#692](https://github.com/asciidoc-rs/asciidoc-parser/pull/692))

## [0.23.0](https://github.com/asciidoc-rs/asciidoc-parser/compare/v0.22.1...v0.23.0)
_14 July 2026_

### Added

* Honor cell-level alignment in table header row ([#654](https://github.com/asciidoc-rs/asciidoc-parser/pull/654)) ([#685](https://github.com/asciidoc-rs/asciidoc-parser/pull/685))
* Implement remaining style-specific substitution groups ([#682](https://github.com/asciidoc-rs/asciidoc-parser/pull/682))
* Link notitle and showtitle as inverse title-visibility toggles ([#677](https://github.com/asciidoc-rs/asciidoc-parser/pull/677)) ([#678](https://github.com/asciidoc-rs/asciidoc-parser/pull/678))
* Port system-path root handling in PathResolver::partition_path ([#653](https://github.com/asciidoc-rs/asciidoc-parser/pull/653)) ([#674](https://github.com/asciidoc-rs/asciidoc-parser/pull/674))

### Documented

* Clarify multi-line attribute soft-wrap folding is spec-correct ([#658](https://github.com/asciidoc-rs/asciidoc-parser/pull/658)) ([#671](https://github.com/asciidoc-rs/asciidoc-parser/pull/671))

### Fixed

* Attach block metadata separated from its block by a blank line ([#664](https://github.com/asciidoc-rs/asciidoc-parser/pull/664)) ([#686](https://github.com/asciidoc-rs/asciidoc-parser/pull/686))
* Treat a bare trailing backslash as literal, not a line continuation ([#666](https://github.com/asciidoc-rs/asciidoc-parser/pull/666)) ([#684](https://github.com/asciidoc-rs/asciidoc-parser/pull/684))
* Drop backslash when escaping an attribute reference ([#667](https://github.com/asciidoc-rs/asciidoc-parser/pull/667)) ([#676](https://github.com/asciidoc-rs/asciidoc-parser/pull/676))
* Expand mid-list subs group name in place and de-dup ([#673](https://github.com/asciidoc-rs/asciidoc-parser/pull/673))
* Verify section numbering on/off for sectnums unset in body ([#328](https://github.com/asciidoc-rs/asciidoc-parser/pull/328)) ([#668](https://github.com/asciidoc-rs/asciidoc-parser/pull/668))

### Breaking changes

Linking `notitle` and `showtitle` ([#678](https://github.com/asciidoc-rs/asciidoc-parser/pull/678)) also added a `Copy` derive to the public `ModificationContext` enum. `cargo-semver-checks` classifies any newly added `Copy` impl as technically breaking, which is why this is a minor (`0.x.0`) release. Almost no downstream code needs to change:

* `ModificationContext` — the field-less enum passed to `Parser::with_intrinsic_attribute()` and its variants — now derives `Copy` in addition to `Clone`. Constructing it, passing it to those builder methods, and matching on it all continue to work unchanged. The lint fires only because a `Copy` value is captured by reference (rather than moved) in a **non-`move`** closure ([rust-lang/rust#100905](https://github.com/rust-lang/rust/issues/100905)); the sole way to be affected is code that relied on such a closure *moving* the value to end the original binding's lifetime. If you hit a borrow-checker error along those lines, add `move` to the closure so it captures its own copy. No signature, variant, or field changed.

## [0.22.1](https://github.com/asciidoc-rs/asciidoc-parser/compare/v0.22.0...v0.22.1)
_13 July 2026_

### Added

* Add block search API (find_by equivalent) to Document and Block ([#660](https://github.com/asciidoc-rs/asciidoc-parser/pull/660))

## [0.22.0](https://github.com/asciidoc-rs/asciidoc-parser/compare/v0.21.0...v0.22.0)
_13 July 2026_

### Added

* Parse and expose document subtitle from the title line ([#649](https://github.com/asciidoc-rs/asciidoc-parser/pull/649))
* Expose AsciiDoc table cell as introspectable nested document ([#545](https://github.com/asciidoc-rs/asciidoc-parser/pull/545)) ([#648](https://github.com/asciidoc-rs/asciidoc-parser/pull/648))

### Fixed

* [**breaking**] Report cursor for unresolved include in owned table cell ([#641](https://github.com/asciidoc-rs/asciidoc-parser/pull/641)) ([#651](https://github.com/asciidoc-rs/asciidoc-parser/pull/651))

### Breaking changes

Reporting the originating cursor for an unresolved include in an owned table cell ([#651](https://github.com/asciidoc-rs/asciidoc-parser/pull/651)) adds a new public field to an externally-constructible struct. Code that builds it with a struct literal must add the new field (`None` preserves the previous behavior):

* `Warning` (`warnings`) gains `origin: Option<SourceLine>`. This carries a pre-resolved originating `(file, line)` for warnings that arise from privately expanded content — an `include::` directive inside an include-expanded table cell — which no document span maps to. Code that only reads warnings (the common case, via `Document::warnings()`) is unaffected.

## [0.21.0](https://github.com/asciidoc-rs/asciidoc-parser/compare/v0.20.0...v0.21.0)
_12 July 2026_

### Added

* Apply leveloffset attribute to section levels ([#609](https://github.com/asciidoc-rs/asciidoc-parser/pull/609)) ([#642](https://github.com/asciidoc-rs/asciidoc-parser/pull/642))
* Support the `title=` block attribute ([#578](https://github.com/asciidoc-rs/asciidoc-parser/pull/578)) ([#643](https://github.com/asciidoc-rs/asciidoc-parser/pull/643))
* [**breaking**] Support xrefstyle full/short cross-reference text formatting ([#640](https://github.com/asciidoc-rs/asciidoc-parser/pull/640))

### Fixed

* Number footnotes in section titles in document order ([#594](https://github.com/asciidoc-rs/asciidoc-parser/pull/594)) ([#646](https://github.com/asciidoc-rs/asciidoc-parser/pull/646))

### Breaking changes

The `full`/`short` `xrefstyle` support ([#640](https://github.com/asciidoc-rs/asciidoc-parser/pull/640)) adds a new public field to three externally-constructible structs. Code that builds any of these with a struct literal must add the new field (all three accept `None` to preserve the previous behavior):

* `RefEntry` (`document::catalog`) gains `signifier: Option<XrefSignifier>`.
* `ResolvedReference` (`parser::reference_resolver`) gains `signifier: Option<XrefSignifier>`. Prefer the `ResolvedReference::new`, `from_entry`, or `with_signifier` constructors over a struct literal to remain source-compatible across future field additions.
* `XrefRenderParams` (`parser::inline_substitution_renderer`) gains `xrefstyle: Option<XrefStyle>`.

## [0.20.0](https://github.com/asciidoc-rs/asciidoc-parser/compare/v0.19.2...v0.20.0)
_12 July 2026_

### Added

* Report the originating cursor for an unresolved include in an AsciiDoc table cell ([#639](https://github.com/asciidoc-rs/asciidoc-parser/pull/639))
* Point attribute-missing=warn at the precise reference ([#637](https://github.com/asciidoc-rs/asciidoc-parser/pull/637))
* [**breaking**] Let IncludeFileHandler transcode non-UTF-8 include content ([#633](https://github.com/asciidoc-rs/asciidoc-parser/pull/633))

### Fixed

* Gate inline autolink `&gt;` alternative to the `&lt;` context ([#503](https://github.com/asciidoc-rs/asciidoc-parser/pull/503)) ([#638](https://github.com/asciidoc-rs/asciidoc-parser/pull/638))
* Improve performance by falling back to shared built-in attributes instead of copying them ([#634](https://github.com/asciidoc-rs/asciidoc-parser/pull/634))

## [0.19.2](https://github.com/asciidoc-rs/asciidoc-parser/compare/v0.19.1...v0.19.2)
_11 July 2026_

### Added

* Recognize language-aware fenced code blocks ([#630](https://github.com/asciidoc-rs/asciidoc-parser/pull/630))

## [0.19.1](https://github.com/asciidoc-rs/asciidoc-parser/compare/v0.19.0...v0.19.1)
_10 July 2026_

### Added

* Seed intrinsic attributes that lock silently ([#626](https://github.com/asciidoc-rs/asciidoc-parser/pull/626))

## [0.19.0](https://github.com/asciidoc-rs/asciidoc-parser/compare/v0.18.0...v0.19.0)
_05 July 2026_

### Added

* Add renderer ergonomics accessors to the public API ([#622](https://github.com/asciidoc-rs/asciidoc-parser/pull/622))
* [**breaking**] Expose resolved document attributes on `Document` ([#623](https://github.com/asciidoc-rs/asciidoc-parser/pull/623))

## [0.18.0](https://github.com/asciidoc-rs/asciidoc-parser/compare/v0.17.0...v0.18.0)
_04 July 2026_

### Added

* Update README to reflect feature-complete status ([#616](https://github.com/asciidoc-rs/asciidoc-parser/pull/616))
* Support fenced code blocks (``` delimiter) ([#599](https://github.com/asciidoc-rs/asciidoc-parser/pull/599)) ([#613](https://github.com/asciidoc-rs/asciidoc-parser/pull/613))
* Retain comments in the data model; implement [comment] block styles ([#612](https://github.com/asciidoc-rs/asciidoc-parser/pull/612))
* Implement include directive lines/tags/indent/leveloffset and URI gating ([#608](https://github.com/asciidoc-rs/asciidoc-parser/pull/608))
* Implement conditional preprocessor directives (ifdef/ifndef/ifeval) ([#606](https://github.com/asciidoc-rs/asciidoc-parser/pull/606))
* Implement cross-reference features and add SDD coverage for xref pages ([#604](https://github.com/asciidoc-rs/asciidoc-parser/pull/604))
* Implement icon macro features and add SDD coverage for icon pages ([#603](https://github.com/asciidoc-rs/asciidoc-parser/pull/603))
* Implement image id= and macro imagesdir= attributes; add SDD coverage for image-format and image-ref ([#602](https://github.com/asciidoc-rs/asciidoc-parser/pull/602))
* Implement safe mode handling and safe-mode-* attributes ([#277](https://github.com/asciidoc-rs/asciidoc-parser/pull/277)) ([#598](https://github.com/asciidoc-rs/asciidoc-parser/pull/598))
* Implement inline and interactive SVG image options ([#272](https://github.com/asciidoc-rs/asciidoc-parser/pull/272)) ([#596](https://github.com/asciidoc-rs/asciidoc-parser/pull/596))
* Implement keyboard, button, and menu UI macros ([#263](https://github.com/asciidoc-rs/asciidoc-parser/pull/263)) ([#595](https://github.com/asciidoc-rs/asciidoc-parser/pull/595))
* Implement footnote inline macro ([#591](https://github.com/asciidoc-rs/asciidoc-parser/pull/591))
* Add include directive spec coverage; match Asciidoctor escaping ([#588](https://github.com/asciidoc-rs/asciidoc-parser/pull/588))
* Implement captioned titles for listing/source and image blocks ([#587](https://github.com/asciidoc-rs/asciidoc-parser/pull/587))
* Implement index terms (user-index) ([#586](https://github.com/asciidoc-rs/asciidoc-parser/pull/586))
* Implement block masquerading ([#584](https://github.com/asciidoc-rs/asciidoc-parser/pull/584))

### Documented

* Formally decline inline attribute entries / cellbgcolor ([#547](https://github.com/asciidoc-rs/asciidoc-parser/pull/547)) ([#607](https://github.com/asciidoc-rs/asciidoc-parser/pull/607))

### Other

* Add SDD coverage for faq and glossary pages ([#610](https://github.com/asciidoc-rs/asciidoc-parser/pull/610))

## [0.17.0](https://github.com/asciidoc-rs/asciidoc-parser/compare/v0.16.0...v0.17.0)
_30 June 2026_

### Added

* Implement predefined document attributes (document-attributes-ref) ([#577](https://github.com/asciidoc-rs/asciidoc-parser/pull/577))
* Implement bibliography sections, entries, and anchors ([#479](https://github.com/asciidoc-rs/asciidoc-parser/pull/479)) ([#580](https://github.com/asciidoc-rs/asciidoc-parser/pull/580))
* Implement STEM (stem/asciimath/latexmath) inline and block support ([#261](https://github.com/asciidoc-rs/asciidoc-parser/pull/261)) ([#576](https://github.com/asciidoc-rs/asciidoc-parser/pull/576))
* Implement docinfo files (head/header/footer resolution) ([#574](https://github.com/asciidoc-rs/asciidoc-parser/pull/574))
* Implement appendix caption/label (appendix-caption) ([#575](https://github.com/asciidoc-rs/asciidoc-parser/pull/575))
* Implement counter attribute references ([#569](https://github.com/asciidoc-rs/asciidoc-parser/pull/569))
* Add support for checklists (task lists) ([#572](https://github.com/asciidoc-rs/asciidoc-parser/pull/572))
* Complete ID-attribute features (xreflabel + inline shorthand ID registration) ([#567](https://github.com/asciidoc-rs/asciidoc-parser/pull/567))
* Implement all predefined character replacement attributes ([#568](https://github.com/asciidoc-rs/asciidoc-parser/pull/568))
* Drop blocks whose macro target references a missing attribute ([#566](https://github.com/asciidoc-rs/asciidoc-parser/pull/566))
* Handle unresolved attribute references (attribute-missing) ([#563](https://github.com/asciidoc-rs/asciidoc-parser/pull/563))

### Other

* Enable callout-list tests blocked on callout support ([#311](https://github.com/asciidoc-rs/asciidoc-parser/pull/311)) ([#570](https://github.com/asciidoc-rs/asciidoc-parser/pull/570))

## [0.16.0](https://github.com/asciidoc-rs/asciidoc-parser/compare/v0.15.2...v0.16.0)
_29 June 2026_

### Added

* Finish implementation of TOC parsing ([#561](https://github.com/asciidoc-rs/asciidoc-parser/pull/561))
* Add table of contents (toc) rendering ([#560](https://github.com/asciidoc-rs/asciidoc-parser/pull/560))
* Add support for callouts ([#559](https://github.com/asciidoc-rs/asciidoc-parser/pull/559))
* Add support for open blocks ([#556](https://github.com/asciidoc-rs/asciidoc-parser/pull/556))
* Add support for example blocks ([#555](https://github.com/asciidoc-rs/asciidoc-parser/pull/555))
* Add support for sidebars ([#554](https://github.com/asciidoc-rs/asciidoc-parser/pull/554))
* Add support for collapsible blocks ([#553](https://github.com/asciidoc-rs/asciidoc-parser/pull/553))
* Add support for blockquotes ([#552](https://github.com/asciidoc-rs/asciidoc-parser/pull/552))
* Add support for admonitions ([#551](https://github.com/asciidoc-rs/asciidoc-parser/pull/551))

### Other

* Add spec coverage for archived blocks pages (styles.adoc, nest.adoc) ([#558](https://github.com/asciidoc-rs/asciidoc-parser/pull/558))
* Add spec coverage for verse blocks (verses.adoc) ([#557](https://github.com/asciidoc-rs/asciidoc-parser/pull/557))

## [0.15.2](https://github.com/asciidoc-rs/asciidoc-parser/compare/v0.15.1...v0.15.2)
_26 June 2026_

### Added

* Add support for tables ([#508](https://github.com/asciidoc-rs/asciidoc-parser/pull/508))

### Fixed

* Only honor attrlist shorthand in the first attribute position ([#524](https://github.com/asciidoc-rs/asciidoc-parser/pull/524))

### Updated dependencies

* Update codspeed-criterion-compat requirement in /parser ([#538](https://github.com/asciidoc-rs/asciidoc-parser/pull/538))

## [0.15.1](https://github.com/asciidoc-rs/asciidoc-parser/compare/v0.15.0...v0.15.1)
_20 June 2026_

### Fixed

* Merge multiple block attribute-list lines ([#511](https://github.com/asciidoc-rs/asciidoc-parser/pull/511))

### Other

* Sync asciidoc_lang tests with merged spec text

## [0.15.0](https://github.com/asciidoc-rs/asciidoc-parser/compare/v0.14.5...v0.15.0)
_19 June 2026_

### Added

* Split parsing from inline cross-reference resolution ([#461](https://github.com/asciidoc-rs/asciidoc-parser/pull/461)) ([#505](https://github.com/asciidoc-rs/asciidoc-parser/pull/505))

## [0.14.5](https://github.com/asciidoc-rs/asciidoc-parser/compare/v0.14.4...v0.14.5)
_18 June 2026_

### Fixed

* URL capture group panic/wrong-URL and SkipAheadAndRetry infinite-loop ([#498](https://github.com/asciidoc-rs/asciidoc-parser/pull/498))

## [0.14.4](https://github.com/asciidoc-rs/asciidoc-parser/compare/v0.14.3...v0.14.4)
_07 March 2026_

### Added

* Parse lists of all types ([#458](https://github.com/asciidoc-rs/asciidoc-parser/pull/458))

## [0.14.3](https://github.com/asciidoc-rs/asciidoc-parser/compare/v0.14.2...v0.14.3)
_25 January 2026_

### Fixed

* Unicode safety: `str.split_at` used without regard to character offsets ([#467](https://github.com/asciidoc-rs/asciidoc-parser/pull/467))

## [0.14.2](https://github.com/asciidoc-rs/asciidoc-parser/compare/v0.14.1...v0.14.2)
_17 January 2026_

### Fixed

* Revised the `BlockMetadata::parse` function to accept block metadata items in any order ([#463](https://github.com/asciidoc-rs/asciidoc-parser/pull/463))

## [0.14.1](https://github.com/asciidoc-rs/asciidoc-parser/compare/v0.14.0...v0.14.1)
_02 January 2026_

### Added

* Add new method `IsBlock::rendered_content` ([#459](https://github.com/asciidoc-rs/asciidoc-parser/pull/459))

## [0.14.0](https://github.com/asciidoc-rs/asciidoc-parser/compare/v0.13.1...v0.14.0)
_08 December 2025_

### Added

* Improve handling of paragraph, listing, and literal blocks ([#451](https://github.com/asciidoc-rs/asciidoc-parser/pull/451))

### Updated dependencies

* Update criterion requirement from 0.7.0 to 0.8.0 in /parser ([#452](https://github.com/asciidoc-rs/asciidoc-parser/pull/452))

## [0.13.1](https://github.com/asciidoc-rs/asciidoc-parser/compare/v0.13.0...v0.13.1)
_17 November 2025_

### Fixed

* Review SDD for text formatting and punctuation pages ([#446](https://github.com/asciidoc-rs/asciidoc-parser/pull/446))

## [0.13.0](https://github.com/asciidoc-rs/asciidoc-parser/compare/v0.12.0...v0.13.0)
_16 November 2025_

### Added

* Parse thematic and page breaks ([#445](https://github.com/asciidoc-rs/asciidoc-parser/pull/445))
* Implement discrete headings ([#443](https://github.com/asciidoc-rs/asciidoc-parser/pull/443))

## [0.12.0](https://github.com/asciidoc-rs/asciidoc-parser/compare/v0.11.0...v0.12.0)
_15 November 2025_

### Added

* Recognize preamble when relevant ([#441](https://github.com/asciidoc-rs/asciidoc-parser/pull/441))
* Implement `hardbreaks-option` document attribute ([#437](https://github.com/asciidoc-rs/asciidoc-parser/pull/437))

## [0.11.0](https://github.com/asciidoc-rs/asciidoc-parser/compare/v0.10.0...v0.11.0)
_02 November 2025_

The major theme for this release is support for **[Sections](https://docs.asciidoctor.org/asciidoc/latest/sections/titles-and-levels/).**

### Added

* Add support for appendix section type ([#435](https://github.com/asciidoc-rs/asciidoc-parser/pull/435))
* Add `block_style` accessor to `Attrlist` ([#434](https://github.com/asciidoc-rs/asciidoc-parser/pull/434))
* Assign section numbers when parsing ([#429](https://github.com/asciidoc-rs/asciidoc-parser/pull/429))
* Add support for reftext throughout block data model ([#421](https://github.com/asciidoc-rs/asciidoc-parser/pull/421))
* Parse `reftext` attribute on section blocks ([#420](https://github.com/asciidoc-rs/asciidoc-parser/pull/420))
* Implement auto-generation of section IDs when appropriate ([#412](https://github.com/asciidoc-rs/asciidoc-parser/pull/412))
* Implement a document catalog ([#414](https://github.com/asciidoc-rs/asciidoc-parser/pull/414))
* Support Markdown-style (`##`, etc) section headings ([#406](https://github.com/asciidoc-rs/asciidoc-parser/pull/406))

### Fixed

* Fix internal docs ([#419](https://github.com/asciidoc-rs/asciidoc-parser/pull/419))
* `Section::parse` should register manual IDs ([#418](https://github.com/asciidoc-rs/asciidoc-parser/pull/418))
* Don't warn on skipped section level at root of document ([#407](https://github.com/asciidoc-rs/asciidoc-parser/pull/407))
* Enforce limits on section levels ([#404](https://github.com/asciidoc-rs/asciidoc-parser/pull/404))

## [0.10.0](https://github.com/asciidoc-rs/asciidoc-parser/compare/v0.9.0...v0.10.0)
_14 October 2025_

### Added

* Implement basic `include::` directive handling with a preprocessor ([#397](https://github.com/asciidoc-rs/asciidoc-parser/pull/397))

## [0.9.0](https://github.com/asciidoc-rs/asciidoc-parser/compare/v0.8.0...v0.9.0)
_12 October 2025_

### Added

* Add new function `Parser::with_inline_substitution_renderer` ([#394](https://github.com/asciidoc-rs/asciidoc-parser/pull/394))

### Fixed

* Revise `Parser::with_inline_substitution_renderer` to return a modified Self ([#396](https://github.com/asciidoc-rs/asciidoc-parser/pull/396))

## [0.8.0](https://github.com/asciidoc-rs/asciidoc-parser/compare/v0.7.0...v0.8.0)
_10 October 2025_

### Added

* Support compound names in author line ([#391](https://github.com/asciidoc-rs/asciidoc-parser/pull/391))
* Apply title substitutions when parsing section titles ([#390](https://github.com/asciidoc-rs/asciidoc-parser/pull/390))
* Set derived author name attributes when :author: attribute is set in document header ([#388](https://github.com/asciidoc-rs/asciidoc-parser/pull/388))
* Parse revision line in document header ([#377](https://github.com/asciidoc-rs/asciidoc-parser/pull/377))
* Refactor document header parsing ([#375](https://github.com/asciidoc-rs/asciidoc-parser/pull/375))
* Implement parsing for author line ([#374](https://github.com/asciidoc-rs/asciidoc-parser/pull/374))

### Fixed

* Set document attributes from revision line ([#392](https://github.com/asciidoc-rs/asciidoc-parser/pull/392))
* Author line parsing had several bugs ([#387](https://github.com/asciidoc-rs/asciidoc-parser/pull/387))
* Set document attributes from author line ([#384](https://github.com/asciidoc-rs/asciidoc-parser/pull/384))
* Set `doctitle` attribute from document header title line ([#381](https://github.com/asciidoc-rs/asciidoc-parser/pull/381))
* Allow comment lines between document start and title ([#368](https://github.com/asciidoc-rs/asciidoc-parser/pull/368))

### Updated dependencies

* Update codspeed-criterion-compat requirement in /parser ([#389](https://github.com/asciidoc-rs/asciidoc-parser/pull/389))

## [0.7.0](https://github.com/asciidoc-rs/asciidoc-parser/compare/v0.6.0...v0.7.0)
_18 September 2025_

### Added

* Implement inline anchor macro substitution ([#363](https://github.com/asciidoc-rs/asciidoc-parser/pull/363))
* Recognize anchor syntax when parsing `Attrlist` ([#362](https://github.com/asciidoc-rs/asciidoc-parser/pull/362))
* Implement `Default` for `Span` ([#355](https://github.com/asciidoc-rs/asciidoc-parser/pull/355))
* Add `Default` implementation to `Attrlist` ([#353](https://github.com/asciidoc-rs/asciidoc-parser/pull/353))

### Fixed

* Block metadata should ignore block anchor if the anchor name is invalid ([#366](https://github.com/asciidoc-rs/asciidoc-parser/pull/366))
* Apply normal substitutions in `ElementAttribute::parse` but only when parsing attrlists for blocks and only when the value is single-quoted ([#361](https://github.com/asciidoc-rs/asciidoc-parser/pull/361))
* Attribute value with unmatched initial quote ends at next comma or EOF instead ([#359](https://github.com/asciidoc-rs/asciidoc-parser/pull/359))
* Trim trailing whitespace from attrlist values ([#358](https://github.com/asciidoc-rs/asciidoc-parser/pull/358))
* A named attribute with the exact value "None" should be ignored ([#350](https://github.com/asciidoc-rs/asciidoc-parser/pull/350))
* Quoted attribute value should unescape quotes inside the value ([#348](https://github.com/asciidoc-rs/asciidoc-parser/pull/348))

### Other

* Improve SDD coverage for ID page ([#364](https://github.com/asciidoc-rs/asciidoc-parser/pull/364))

## [0.6.0](https://github.com/asciidoc-rs/asciidoc-parser/compare/v0.5.0...v0.6.0)
_08 September 2025_

### Added

* Implement `link:` macros ([#330](https://github.com/asciidoc-rs/asciidoc-parser/pull/330))
* Add new function `Parser::is_attribute_set` ([#332](https://github.com/asciidoc-rs/asciidoc-parser/pull/332))
* Do not support setting document attributes inline ([#324](https://github.com/asciidoc-rs/asciidoc-parser/pull/324))
* Parse document attributes and record them as "blocks" ([#320](https://github.com/asciidoc-rs/asciidoc-parser/pull/320))

### Fixed

* Attrlist should not look for shorthand values if first value is entirely quoted ([#334](https://github.com/asciidoc-rs/asciidoc-parser/pull/334))
* Allow empty positional attribute when parsing attrlist ([#331](https://github.com/asciidoc-rs/asciidoc-parser/pull/331))
* Delimited block should return a delimited block even if end delimiter is not found ([#318](https://github.com/asciidoc-rs/asciidoc-parser/pull/318))

## [0.5.0](https://github.com/asciidoc-rs/asciidoc-parser/compare/v0.4.0...v0.5.0)
_16 August 2025_

### Added

* Make `SubstitutionGroup` and `SubstitutionStep` public ([#302](https://github.com/asciidoc-rs/asciidoc-parser/pull/302))
* [**breaking**] Move `Content` into its own module ([#301](https://github.com/asciidoc-rs/asciidoc-parser/pull/301))
* [**breaking**] All block types now apply normal substitutions to their title ([#299](https://github.com/asciidoc-rs/asciidoc-parser/pull/299))
* [**breaking**] Apply header substitution group when parsing title in `Header` ([#295](https://github.com/asciidoc-rs/asciidoc-parser/pull/295))
* Attribute values set in document header can be used later ([#293](https://github.com/asciidoc-rs/asciidoc-parser/pull/293))
* [**breaking**] Rework document attribute parsing ([#292](https://github.com/asciidoc-rs/asciidoc-parser/pull/292))
* [**breaking**] Remove lifetime from `InterpretedValue` and `AllowableValue` ([#291](https://github.com/asciidoc-rs/asciidoc-parser/pull/291))
* [**breaking**] Revise HasSpan::span() to return Span by value not reference ([#290](https://github.com/asciidoc-rs/asciidoc-parser/pull/290))
* [**breaking**] Change `Parser::parse` so that parser state is available after the fact ([#289](https://github.com/asciidoc-rs/asciidoc-parser/pull/289))
* [**breaking**] Replace `MacroBlock` with `MediaBlock` ([#284](https://github.com/asciidoc-rs/asciidoc-parser/pull/284))
* Implement `image:` and `icon:` macro substitutions ([#264](https://github.com/asciidoc-rs/asciidoc-parser/pull/264))
* Add `path_resolver` member to `Parser` ([#275](https://github.com/asciidoc-rs/asciidoc-parser/pull/275))
* Implement (part of) `PathResolver` struct ([#273](https://github.com/asciidoc-rs/asciidoc-parser/pull/273))
* Adopt Rust edition 2024 and bump MSRV to 1.88 ([#274](https://github.com/asciidoc-rs/asciidoc-parser/pull/274))
* [**breaking**] Attribute entry values should have special chars and document attribute substitutions applied ([#268](https://github.com/asciidoc-rs/asciidoc-parser/pull/268))
* Implement passthroughs ([#259](https://github.com/asciidoc-rs/asciidoc-parser/pull/259))
* Implement post-replacement substitution ([#257](https://github.com/asciidoc-rs/asciidoc-parser/pull/257))
* Add `has_option` accessor to `IsBlock` and `Attrlist` ([#258](https://github.com/asciidoc-rs/asciidoc-parser/pull/258))
* Implement character replacement substitutions ([#256](https://github.com/asciidoc-rs/asciidoc-parser/pull/256))
* Implement attribute substitution ([#255](https://github.com/asciidoc-rs/asciidoc-parser/pull/255))
* Apply substitutions when parsing simple and raw-delimited blocks ([#253](https://github.com/asciidoc-rs/asciidoc-parser/pull/253))
* Add `substitution_group` accessor to `IsBlock` trait ([#252](https://github.com/asciidoc-rs/asciidoc-parser/pull/252))
* Implement `SubstitutionGroup` ([#251](https://github.com/asciidoc-rs/asciidoc-parser/pull/251))
* Add a reference to `InlineSubstitutionRenderer` to `Parser` ([#250](https://github.com/asciidoc-rs/asciidoc-parser/pull/250))
* [**breaking**] Revise `Content` to be a simple text container with copy-on-write for substitutions ([#241](https://github.com/asciidoc-rs/asciidoc-parser/pull/241))

### Fixed

* Look for correct name `post_replacements` in `SubstitutionsGroup::from_custom_string` ([#312](https://github.com/asciidoc-rs/asciidoc-parser/pull/312))
* `SubstitutionGroup::from_custom_string` should recognize the name `none` ([#309](https://github.com/asciidoc-rs/asciidoc-parser/pull/309))
* Allow substition group for simple and raw delimited blocks to be overridden by `subs` attribute ([#303](https://github.com/asciidoc-rs/asciidoc-parser/pull/303))
* Use new partial lookahead replacer to fix monospace parsing edge case ([#282](https://github.com/asciidoc-rs/asciidoc-parser/pull/282))
* Apply attribute value substitution before parsing `Attrlist` ([#271](https://github.com/asciidoc-rs/asciidoc-parser/pull/271))
* `Attrlist` should trim trailing whitespace from shorthand items ([#245](https://github.com/asciidoc-rs/asciidoc-parser/pull/245))

### Updated dependencies

* Update criterion requirement from 0.6.0 to 0.7.0 in /parser ([#286](https://github.com/asciidoc-rs/asciidoc-parser/pull/286))
* Update codspeed-criterion-compat requirement in /parser ([#267](https://github.com/asciidoc-rs/asciidoc-parser/pull/267))
* Update criterion requirement from 0.5.1 to 0.6.0 in /parser ([#248](https://github.com/asciidoc-rs/asciidoc-parser/pull/248))

## [0.4.0](https://github.com/asciidoc-rs/asciidoc-parser/compare/v0.3.1...v0.4.0)
_27 April 2025_

### Major change

In this release, I replaced the previous "inline content" model with a new `Content` model which more accurately matches the manner in which Asciidoc handles [content substitutions](https://docs.asciidoctor.org/asciidoc/latest/subs/).

### Added

* Change `RawDelimitedBlock` to use `Content` for its inner body ([#238](https://github.com/asciidoc-rs/asciidoc-parser/pull/238))
* Introduce `Content` model for rendered block content ([#236](https://github.com/asciidoc-rs/asciidoc-parser/pull/236))
* Plumb `&mut Parser` through to the block-level parsers ([#235](https://github.com/asciidoc-rs/asciidoc-parser/pull/235))
* Add internal `AttributeValue` struct for a single document attribute value ([#232](https://github.com/asciidoc-rs/asciidoc-parser/pull/232))
* [**breaking**] Introduce new `Parser` struct which can configure and initiate parsing ([#233](https://github.com/asciidoc-rs/asciidoc-parser/pull/233))
* [**breaking**] Rename `AttributeValue` to `InterpretedValue` ([#229](https://github.com/asciidoc-rs/asciidoc-parser/pull/229))
* [**breaking**] Remove inline content model ([#228](https://github.com/asciidoc-rs/asciidoc-parser/pull/228))
* Add new fn `Span::take_non_empty_lines` ([#225](https://github.com/asciidoc-rs/asciidoc-parser/pull/225))

## [0.3.1](https://github.com/asciidoc-rs/asciidoc-parser/compare/v0.3.0...v0.3.1)
_14 April 2025_

### Fixed

* Document attribute values that continue with `+` should include a line-end ([#221](https://github.com/asciidoc-rs/asciidoc-parser/pull/221))
* User-defined attribute names may start with a digit ([#220](https://github.com/asciidoc-rs/asciidoc-parser/pull/220))
* Enforce document attribute name restrictions (revert most of #215) ([#218](https://github.com/asciidoc-rs/asciidoc-parser/pull/218))
* Document attribute names are free-form ([#215](https://github.com/asciidoc-rs/asciidoc-parser/pull/215))

## [0.3.0](https://github.com/asciidoc-rs/asciidoc-parser/compare/v0.2.0...v0.3.0)
_11 April 2025_

### Added

* Check block anchor name for valid XML name characters ([#208](https://github.com/asciidoc-rs/asciidoc-parser/pull/208))
* Add support for block anchor syntax ([#205](https://github.com/asciidoc-rs/asciidoc-parser/pull/205))
* Add `options` accessor to `IsBlock` trait ([#198](https://github.com/asciidoc-rs/asciidoc-parser/pull/198))
* Add `options` accessor to `Attrlist` ([#197](https://github.com/asciidoc-rs/asciidoc-parser/pull/197))
* Add `roles` accessor to `IsBlock` trait ([#195](https://github.com/asciidoc-rs/asciidoc-parser/pull/195))
* Add `roles` accessor to `Attrlist` ([#193](https://github.com/asciidoc-rs/asciidoc-parser/pull/193))
* Bump MSRV to 1.81.0 ([#194](https://github.com/asciidoc-rs/asciidoc-parser/pull/194))
* Add method `IsBlock::id()` ([#184](https://github.com/asciidoc-rs/asciidoc-parser/pull/184))
* Add new trait function `IsBlock::resolved_style` ([#182](https://github.com/asciidoc-rs/asciidoc-parser/pull/182))
* Add new method `IsBlock::declared_style` ([#179](https://github.com/asciidoc-rs/asciidoc-parser/pull/179))
* Rename `IsBlock::context` to `raw_context` ([#178](https://github.com/asciidoc-rs/asciidoc-parser/pull/178))

### Fixed

* Add coverage for positional attributes in spec ([#202](https://github.com/asciidoc-rs/asciidoc-parser/pull/202))

### Other

* Fix link to AsciiDoc repo
* Add license info for AsciiDoc language snapshot

## [0.2.0](https://github.com/asciidoc-rs/asciidoc-parser/compare/v0.1.1...v0.2.0)
_30 November 2024_

### Added

* Parse attribute lists for blocks ([#164](https://github.com/asciidoc-rs/asciidoc-parser/pull/164))
* Add support for block titles using `.(title)` syntax ([#158](https://github.com/asciidoc-rs/asciidoc-parser/pull/158))
* SDD: Delimited blocks ([#157](https://github.com/asciidoc-rs/asciidoc-parser/pull/157))
* Add support for compound delimited blocks ([#150](https://github.com/asciidoc-rs/asciidoc-parser/pull/150))

### Fixed

* Add coverage for a missing case of `TInline::Span`
* Resolve new Clippy warnings for Rust 1.83 ([#161](https://github.com/asciidoc-rs/asciidoc-parser/pull/161))
* Do not treat triple-hyphen as a delimiter for open block ([#156](https://github.com/asciidoc-rs/asciidoc-parser/pull/156))
* `Span.trim_remainder` gave incorrect result if `after` was incomplete subset of `self` ([#147](https://github.com/asciidoc-rs/asciidoc-parser/pull/147))

### Updated dependencies

* Update thiserror requirement from 1.0.63 to 2.0.1 ([#152](https://github.com/asciidoc-rs/asciidoc-parser/pull/152))

## [0.1.1](https://github.com/asciidoc-rs/asciidoc-parser/compare/v0.1.0...v0.1.1)
_26 October 2024_

### Fixed

* Copy/paste error in crate description

## [0.1.0](https://github.com/asciidoc-rs/asciidoc-parser/releases/tag/v0.1.0)
_26 October 2024_

* Initial public release of this crate. (Still very much a work-in-progress.)
