use crate::tests::prelude::*;

track_file!("ref/asciidoc-lang/docs/modules/macros/pages/xref-text-and-style.adoc");

non_normative!(
    r##"
= Cross Reference Text and Styles

You can customize the style of the automatic cross reference text using the `xrefstyle` document attribute.
This customization brings the cross reference text formatting from the DocBook toolchain to AsciiDoc processing, specifically during conversion.

CAUTION: Since this is a newer feature of the AsciiDoc language, it may not be supported by all converters.
Where you can find support for it is in Asciidoctor's HTML, PDF, and EPUB 3 converters.
It's not supported by the DocBook converter since it's a feature the DocBook toolchain already provides.

"##
);

#[test]
fn default_styling_uses_title_or_reftext() {
    verifies!(
        r##"
== Default styling

By default, the cross reference text matches the title of the referenced element.
For example, if you're linking to a section titled “Installation”, the text of the cross reference link appears as:

====
Installation
====

If the reftext attribute is specified on the referenced element, that value is preferred over its title.
For example, let's assume the section from the previous example was written as:

[source]
----
[reftext="Installation Procedure"]
=== Installation
----

In this case, the text of the cross reference link appears as:

====
Installation Procedure
====

Attribute references are substituted in the reftext during parsing and reftext substitutions (specialchars, quotes, and replacements) are applied to the value when it's used during conversion.

If the reftext is not specified, the text of the cross reference is automatically generated.
By default, this text is the title of the reference.

"##
    );

    // By default the cross-reference text is the target's title.
    let doc = Parser::default().parse("See <<Installation>>.\n\n== Installation\n");

    assert_eq!(
        rendered_paragraphs(&doc),
        &[r##"See <a href="#_installation">Installation</a>."##]
    );

    // An explicit reftext on the target is preferred over its title.
    let doc = Parser::default().parse(
        "See <<install>>.\n\n[reftext=\"Installation Procedure\",id=install]\n== Installation\n",
    );

    assert_eq!(
        rendered_paragraphs(&doc),
        &[r##"See <a href="#install">Installation Procedure</a>."##]
    );
}

non_normative!(
    r##"
== Cross reference styles

The generated text of a cross reference is controlled by the xrefstyle.
It will also vary for different element types (section, figure, etc).
Let's consider the following document to learn how the xrefstyle value affects the generated text of a cross reference.

[,asciidoc]
----
== Installation

.Big Cats
image::big-cats.png[]
----

"##
);

/// Builds the spec's running-example document under the given `header` lines: a
/// section titled "Installation" numbered 2.3 and a captioned figure "Big Cats"
/// (Figure 1), preceded by a paragraph that cross-references both.
fn installation_and_figure(header: &str) -> String {
    format!(
        "{header}\n\n\
         Section: <<install>>. Figure: <<big-cats>>.\n\n\
         == One\n\n== Two\n\n=== Two-A\n\n=== Two-B\n\n\
         [#install]\n=== Installation\n\n\
         .Big Cats\n[#big-cats]\nimage::big-cats.png[]\n"
    )
}

/// Parses `input` and returns its first rendered paragraph (the one carrying
/// the cross references in these tests).
fn first_paragraph(input: &str) -> String {
    rendered_paragraphs(&Parser::default().parse(input))
        .into_iter()
        .next()
        .unwrap_or_default()
}

#[test]
fn cross_reference_styles() {
    verifies!(
        r##"
There are three built-in styles supported by the xrefstyle document attribute that you can choose from to customize the generated text of a cross reference.

 :xrefstyle: full:: Uses the signifier for the reference followed by the reference number and emphasized (chapter or appendix) or title enclosed in quotes (e.g., Section 2.3, “Installation”) (e.g., Figure 1, “Big Cats”).

 :xrefstyle: short:: Uses the signifier for the reference followed by the reference number (e.g., Section 2.3) (e.g., Figure 1).

 :xrefstyle: basic:: Uses the title only, only applying emphasis if the reference is a chapter or appendix (e.g., Installation) (e.g., Big Cats).

The `xrefstyle` attribute can also be specified directly on the xref:xref.adoc[xref macro] to override the xrefstyle value for a single reference (e.g., `+xref:installation[xrefstyle=short]+`).
The element attribute supports the same three styles.

The xrefstyle formatting only applies to references that have both a title and number (or explicit caption), but no explicit reftext.
If the reference is a chapter or an appendix, the title is displayed in italics instead of quotes (even when the xrefstyle is basic).

Let's assume you want to reference a section titled “Installation” that has the number 2.3.
The *full* style is displayed as:

====
Section 2.3, “Installation”
====

The *short* style is displayed as:

====
Section 2.3
====

The *basic* style is displayed as:

====
Installation
====

The *full* and *short* styles only apply for references that have a caption.
Specifically, the corresponding `<context>-caption` attribute must be set for the target's block type (e.g., `listing-caption` for listing blocks, `example-caption` for example blocks, `table-caption` for tables, etc.).
Otherwise, the *basic* style is used.

"##
    );

    // `full`: the signifier and number, then the title in typographic quotes.
    // A section takes its signifier from `section-refsig` ("Section"); a figure
    // (captioned image) from its `figure-caption` label ("Figure").
    assert_eq!(
        first_paragraph(&installation_and_figure(":sectnums:\n:xrefstyle: full")),
        r##"Section: <a href="#install">Section 2.3, &#8220;Installation&#8221;</a>. Figure: <a href="#big-cats">Figure 1, &#8220;Big Cats&#8221;</a>."##
    );

    // `short`: the signifier and number only.
    assert_eq!(
        first_paragraph(&installation_and_figure(":sectnums:\n:xrefstyle: short")),
        r##"Section: <a href="#install">Section 2.3</a>. Figure: <a href="#big-cats">Figure 1</a>."##
    );

    // `basic`: the title only (no emphasis, since neither is a chapter or
    // appendix).
    assert_eq!(
        first_paragraph(&installation_and_figure(":sectnums:\n:xrefstyle: basic")),
        r##"Section: <a href="#install">Installation</a>. Figure: <a href="#big-cats">Big Cats</a>."##
    );

    // The `xrefstyle=` attribute on the xref macro overrides the document value
    // for a single reference.
    let doc = Parser::default().parse(
        ":sectnums:\n:xrefstyle: full\n\n\
         Full: <<install>>. Short: xref:install[xrefstyle=short].\n\n\
         == One\n\n== Two\n\n=== Two-A\n\n=== Two-B\n\n[#install]\n=== Installation\n",
    );
    assert_eq!(
        rendered_paragraphs(&doc),
        &[
            r##"Full: <a href="#install">Section 2.3, &#8220;Installation&#8221;</a>. Short: <a href="#install">Section 2.3</a>."##
        ]
    );

    // A chapter or appendix title is emphasized (rendered in `<em>`) instead of
    // quoted — in every style, including `basic`. An appendix is lettered (A,
    // B, ...) and takes its signifier from `appendix-refsig`.
    let appendix = |style: &str| {
        format!(":xrefstyle: {style}\n\nSee <<data>>.\n\n[appendix]\n[#data]\n== Data\n")
    };
    assert_eq!(
        first_paragraph(&appendix("full")),
        r##"See <a href="#data">Appendix A, <em>Data</em></a>."##
    );
    assert_eq!(
        first_paragraph(&appendix("short")),
        r##"See <a href="#data">Appendix A</a>."##
    );
    assert_eq!(
        first_paragraph(&appendix("basic")),
        r##"See <a href="#data"><em>Data</em></a>."##
    );

    // A chapter is a level-1 section in a `book`; it takes its signifier from
    // `chapter-refsig`, and its title is emphasized too.
    let chapter = |style: &str| {
        format!(
            ":doctype: book\n:sectnums:\n:xrefstyle: {style}\n\n\
             See <<install>>.\n\n[#install]\n== Installation\n"
        )
    };
    assert_eq!(
        first_paragraph(&chapter("full")),
        r##"See <a href="#install">Chapter 1, <em>Installation</em></a>."##
    );
    assert_eq!(
        first_paragraph(&chapter("short")),
        r##"See <a href="#install">Chapter 1</a>."##
    );
    assert_eq!(
        first_paragraph(&chapter("basic")),
        r##"See <a href="#install"><em>Installation</em></a>."##
    );

    // The formatting applies only when the target has no explicit reftext: an
    // explicit reftext is used verbatim, whatever the style.
    let doc = Parser::default().parse(
        ":sectnums:\n:xrefstyle: full\n\nSee <<install>>.\n\n\
         [reftext=\"the installer\"]\n[#install]\n== Installation\n",
    );
    assert_eq!(
        rendered_paragraphs(&doc),
        &[r##"See <a href="#install">the installer</a>."##]
    );

    // The *full* and *short* styles apply only to a target with a caption. A
    // listing has no caption unless `listing-caption` is set, so it falls back
    // to *basic* (its title) — then gains a "Listing 1" caption once the
    // attribute is set.
    let listing = ":xrefstyle: short\n\nSee <<lst>>.\n\n.My Code\n[#lst]\n----\ncode\n----\n";
    assert_eq!(
        first_paragraph(listing),
        r##"See <a href="#lst">My Code</a>."##
    );
    assert_eq!(
        first_paragraph(&format!(":listing-caption: Listing\n{listing}")),
        r##"See <a href="#lst">Listing 1</a>."##
    );
}

#[test]
fn reference_signifiers() {
    verifies!(
        r##"
== Reference signifiers

You can use document attributes to customize the signifier that is placed in front of the reference's number.
This [.term]*reference signifier* indicates the reference's type (e.g., Chapter or Section).

* `chapter-refsig` -- defines the signifier to use for a cross reference to a chapter (default: Chapter)
* `section-refsig` -- defines the signifier to use for a cross reference to a section (default: Section)
* `appendix-refsig` -- defines the signifier to use for a cross reference to an appendix (default: Appendix)

(The signifier attribute for a part cross reference will be introduced once numeration is supported for parts).

For example, to customize the word “Section”, define the `section-refsig` attribute in the document header:

[source]
----
:section-refsig: Sect.
----

The *full* xrefstyle would then be displayed as:

====
Sect. 2.3, “Installation”
====

The *short* xrefstyle would be displayed as:

====
Sect. 2.3
====

If you unset the attribute, the signifier is dropped from the cross reference text.
For example:

[source]
----
:!section-refsig:
----

In this case, the *full* xrefstyle will display only the number and title:

====
2.3, “Installation”
====

The *short* xrefstyle will fall back to the number only:

====
2.3
====

The *basic* xrefstyle is unaffected by the value of the signifier.

"##
    );

    // Customizing `section-refsig` replaces the word in front of a section's
    // number. (`chapter-refsig` applies to a chapter, which an unstyled level-1
    // section is only in the `book` doctype; see
    // `chapter_refsig_customizes_chapters`.)
    // The figure signifier, from `figure-caption`, is unaffected.
    assert_eq!(
        first_paragraph(&installation_and_figure(
            ":sectnums:\n:xrefstyle: full\n:section-refsig: Sect."
        )),
        r##"Section: <a href="#install">Sect. 2.3, &#8220;Installation&#8221;</a>. Figure: <a href="#big-cats">Figure 1, &#8220;Big Cats&#8221;</a>."##
    );
    assert_eq!(
        first_paragraph(&installation_and_figure(
            ":sectnums:\n:xrefstyle: short\n:section-refsig: Sect."
        )),
        r##"Section: <a href="#install">Sect. 2.3</a>. Figure: <a href="#big-cats">Figure 1</a>."##
    );

    // Unsetting the signifier drops the word, leaving only the number; *short*
    // then falls back to the number alone.
    assert_eq!(
        first_paragraph(&installation_and_figure(
            ":sectnums:\n:xrefstyle: full\n:!section-refsig:"
        )),
        r##"Section: <a href="#install">2.3, &#8220;Installation&#8221;</a>. Figure: <a href="#big-cats">Figure 1, &#8220;Big Cats&#8221;</a>."##
    );
    assert_eq!(
        first_paragraph(&installation_and_figure(
            ":sectnums:\n:xrefstyle: short\n:!section-refsig:"
        )),
        r##"Section: <a href="#install">2.3</a>. Figure: <a href="#big-cats">Figure 1</a>."##
    );

    // The *basic* xrefstyle uses the title only, so it is unaffected by the
    // signifier's value (set or unset).
    assert_eq!(
        first_paragraph(&installation_and_figure(
            ":sectnums:\n:xrefstyle: basic\n:section-refsig: Sect."
        )),
        r##"Section: <a href="#install">Installation</a>. Figure: <a href="#big-cats">Big Cats</a>."##
    );
}

#[test]
fn anchor_reftext_suppresses_signifier() {
    // A `[[id,reftext]]` block anchor supplies an explicit reftext, which is
    // used verbatim even under `full`/`short` — the section is *not* rendered
    // as "Section 2.3". (Regression: the signifier gate previously checked only
    // the `reftext` attribute, not the anchor reftext.)
    let input = "\
        :sectnums:\n:xrefstyle: full\n\n\
        See <<install>>.\n\n\
        == One\n\n== Two\n\n=== Two-A\n\n=== Two-B\n\n\
        [[install,Read the install guide]]\n=== Installation\n";

    assert_eq!(
        first_paragraph(input),
        r##"See <a href="#install">Read the install guide</a>."##
    );
}

#[test]
fn non_integer_caption_counter_keeps_signifier() {
    // A captioned block whose context counter holds a non-integer value (here
    // `figure-number` seeded to render "Figure B") is genuinely auto-numbered
    // even though it exposes no bare integer number. `full`/`short` must still
    // build the signifier from its caption rather than falling back to the
    // title. (Regression: the gate previously required an integer number.)
    let numbered = "\
        :xrefstyle: {style}\n:figure-number: A\n\n\
        See <<big-cats>>.\n\n\
        .Big Cats\n[#big-cats]\nimage::big-cats.png[]\n";

    assert_eq!(
        first_paragraph(&numbered.replace("{style}", "full")),
        r##"See <a href="#big-cats">Figure B, &#8220;Big Cats&#8221;</a>."##
    );
    assert_eq!(
        first_paragraph(&numbered.replace("{style}", "short")),
        r##"See <a href="#big-cats">Figure B</a>."##
    );

    // An explicit caption override, by contrast, is not numbered and gets no
    // signifier, so `full` falls back to the title. An override can come from
    // the block attrlist, the image macro's own attrlist, or a document-wide
    // `caption` attribute — each suppresses the signifier.
    let expected = r##"See <a href="#big-cats">Big Cats</a>."##;

    let block_attr_override = "\
        :xrefstyle: full\n\n\
        See <<big-cats>>.\n\n\
        .Big Cats\n[#big-cats,caption=\"Plate \"]\nimage::big-cats.png[]\n";
    assert_eq!(first_paragraph(block_attr_override), expected);

    let macro_attr_override = "\
        :xrefstyle: full\n\n\
        See <<big-cats>>.\n\n\
        .Big Cats\n[#big-cats]\nimage::big-cats.png[caption=\"Plate \"]\n";
    assert_eq!(first_paragraph(macro_attr_override), expected);

    let document_wide_override = "\
        :xrefstyle: full\n:caption: Plate \n\n\
        See <<big-cats>>.\n\n\
        .Big Cats\n[#big-cats]\nimage::big-cats.png[]\n";
    assert_eq!(first_paragraph(document_wide_override), expected);
}

// The two tests below cover special sections outside the `book` doctype. Each
// expected value is Asciidoctor 2.0.26's output for the same input
// (`asciidoctor -e`).

#[test]
fn article_special_sections() {
    let input = |sectnums: &str, style: &str| {
        format!(
            "= Article\n:sectnums: {sectnums}\n:xrefstyle: {style}\n\n\
             [preface#pre]\n== Pre\n\n[glossary#glo]\n== Glo\n\n[#s1]\n== First\n\n\
             see <<s1>> and <<pre>> and <<glo>>\n"
        )
    };

    // A plain `sectnums` does not number special sections, so they show their
    // titles.
    assert_eq!(
        first_paragraph(&input("", "full")),
        r##"see <a href="#s1">Section 1, &#8220;First&#8221;</a> and <a href="#pre">Pre</a> and <a href="#glo">Glo</a>"##
    );

    // `sectnums: all` numbers them too. As in a book, a special section takes
    // its signifier from `<style>-refsig`, not `section-refsig`, and as none is
    // set by default, it shows its number alone.
    assert_eq!(
        first_paragraph(&input("all", "full")),
        r##"see <a href="#s1">Section 3, &#8220;First&#8221;</a> and <a href="#pre">1, &#8220;Pre&#8221;</a> and <a href="#glo">2, &#8220;Glo&#8221;</a>"##
    );
    assert_eq!(
        first_paragraph(&input("all", "short")),
        r##"see <a href="#s1">Section 3</a> and <a href="#pre">1</a> and <a href="#glo">2</a>"##
    );
    assert_eq!(
        first_paragraph(&input("all", "basic")),
        r##"see <a href="#s1">First</a> and <a href="#pre">Pre</a> and <a href="#glo">Glo</a>"##
    );

    // A `preface-refsig` gives the preface a signifier, and leaves the glossary
    // without one.
    let with_refsig = |style: &str| {
        input("all", style).replace(
            ":sectnums: all\n",
            ":sectnums: all\n:preface-refsig: Preface\n",
        )
    };
    assert_eq!(
        first_paragraph(&with_refsig("full")),
        r##"see <a href="#s1">Section 3, &#8220;First&#8221;</a> and <a href="#pre">Preface 1, &#8220;Pre&#8221;</a> and <a href="#glo">2, &#8220;Glo&#8221;</a>"##
    );
    assert_eq!(
        first_paragraph(&with_refsig("short")),
        r##"see <a href="#s1">Section 3</a> and <a href="#pre">Preface 1</a> and <a href="#glo">2</a>"##
    );
}

#[test]
fn article_special_sections_are_named_after_their_style() {
    // Outside a book, an `abstract` section is a special section, not a
    // chapter: it has no signifier and its title is quoted.
    let input = "= Article\n:sectnums: all\n:xrefstyle: full\n\n\
        [abstract#abs]\n== Abstract\n\n[#s1]\n== First\n\n\
        see <<abs>> and <<s1>>\n";
    assert_eq!(
        first_paragraph(input),
        r##"see <a href="#abs">1, &#8220;Abstract&#8221;</a> and <a href="#s1">Section 2, &#8220;First&#8221;</a>"##
    );

    // A section styled `chapter` is named a chapter, so its title is
    // emphasized even when it has no number. One styled `part` is not a book
    // part, so `partnums` leaves it unnumbered.
    let input = "= Article\n:sectnums:\n:partnums:\n:xrefstyle: full\n\n\
        [abstract#abs]\n== Abstract\n\n[chapter#ch]\n== Chapter Styled\n\n\
        [part#pt]\n== Part Styled\n\n[#s1]\n== First\n\n\
        see <<abs>> and <<ch>> and <<pt>> and <<s1>>\n";
    assert_eq!(
        first_paragraph(input),
        r##"see <a href="#abs">Abstract</a> and <a href="#ch"><em>Chapter Styled</em></a> and <a href="#pt">Part Styled</a> and <a href="#s1">Section 1, &#8220;First&#8221;</a>"##
    );
}

// The tests below cover cross references in the `book` doctype. Each expected
// value is Asciidoctor 2.0.26's output for the same input (`asciidoctor -e`).

/// A book with a numbered part, a chapter in it, and a section in the chapter,
/// cross-referencing all three under the given `xrefstyle`.
fn book_with_part(style: &str) -> String {
    format!(
        "= Book\n:doctype: book\n:sectnums:\n:partnums:\n:xrefstyle: {style}\n\n\
         [#p1]\n= Part One\n\n[#ch1]\n== First Chapter\n\n[#s1]\n=== Inner\n\n\
         see <<p1>> and <<ch1>> and <<s1>>\n"
    )
}

#[test]
fn book_parts_and_chapters_use_their_signifiers() {
    // A part takes `part-refsig` and a Roman numeral; a chapter takes
    // `chapter-refsig` and an emphasized title; a section below a chapter is
    // still a section.
    assert_eq!(
        first_paragraph(&book_with_part("full")),
        r##"see <a href="#p1">Part I, &#8220;Part One&#8221;</a> and <a href="#ch1">Chapter 1, <em>First Chapter</em></a> and <a href="#s1">Section 1.1, &#8220;Inner&#8221;</a>"##
    );
    assert_eq!(
        first_paragraph(&book_with_part("short")),
        r##"see <a href="#p1">Part I</a> and <a href="#ch1">Chapter 1</a> and <a href="#s1">Section 1.1</a>"##
    );
    assert_eq!(
        first_paragraph(&book_with_part("basic")),
        r##"see <a href="#p1">Part One</a> and <a href="#ch1"><em>First Chapter</em></a> and <a href="#s1">Inner</a>"##
    );

    // Without `xrefstyle`, every target shows its title.
    assert_eq!(
        first_paragraph(&book_with_part("full").replace(":xrefstyle: full\n", "")),
        r##"see <a href="#p1">Part One</a> and <a href="#ch1">First Chapter</a> and <a href="#s1">Inner</a>"##
    );
}

#[test]
fn book_without_parts_numbers_its_chapters() {
    let input = |style: &str| {
        format!(
            "= Book\n:doctype: book\n:sectnums:\n:xrefstyle: {style}\n\n\
             [#ch1]\n== First Chapter\n\n[#s1]\n=== Inner\n\n[#ch2]\n== Second Chapter\n\n\
             see <<ch1>> and <<s1>> and <<ch2>>\n"
        )
    };
    assert_eq!(
        first_paragraph(&input("full")),
        r##"see <a href="#ch1">Chapter 1, <em>First Chapter</em></a> and <a href="#s1">Section 1.1, &#8220;Inner&#8221;</a> and <a href="#ch2">Chapter 2, <em>Second Chapter</em></a>"##
    );
    assert_eq!(
        first_paragraph(&input("short")),
        r##"see <a href="#ch1">Chapter 1</a> and <a href="#s1">Section 1.1</a> and <a href="#ch2">Chapter 2</a>"##
    );
    assert_eq!(
        first_paragraph(&input("basic")),
        r##"see <a href="#ch1"><em>First Chapter</em></a> and <a href="#s1">Inner</a> and <a href="#ch2"><em>Second Chapter</em></a>"##
    );
}

#[test]
fn book_chapters_are_numbered_across_parts() {
    // Chapters are numbered through the whole book, not from 1 in each part;
    // a section takes its chapter's number.
    let input = "= Book\n:doctype: book\n:sectnums:\n:partnums:\n:xrefstyle: full\n\n\
        [#p1]\n= Part One\n\n[#ch1]\n== First Chapter\n\n\
        [#p2]\n= Part Two\n\n[#ch2]\n== Second Chapter\n\n[#s2]\n=== Inner Two\n\n\
        see <<p1>> and <<ch1>> and <<p2>> and <<ch2>> and <<s2>>\n";
    assert_eq!(
        first_paragraph(input),
        r##"see <a href="#p1">Part I, &#8220;Part One&#8221;</a> and <a href="#ch1">Chapter 1, <em>First Chapter</em></a> and <a href="#p2">Part II, &#8220;Part Two&#8221;</a> and <a href="#ch2">Chapter 2, <em>Second Chapter</em></a> and <a href="#s2">Section 2.1, &#8220;Inner Two&#8221;</a>"##
    );
}

#[test]
fn book_part_is_numbered_by_partnums_alone() {
    // Without `partnums` a part has no number, so every style shows its title.
    let unnumbered = |style: &str| book_with_part(style).replace(":partnums:\n", "");
    assert_eq!(
        first_paragraph(&unnumbered("full")),
        r##"see <a href="#p1">Part One</a> and <a href="#ch1">Chapter 1, <em>First Chapter</em></a> and <a href="#s1">Section 1.1, &#8220;Inner&#8221;</a>"##
    );
    assert_eq!(
        first_paragraph(&unnumbered("short")),
        r##"see <a href="#p1">Part One</a> and <a href="#ch1">Chapter 1</a> and <a href="#s1">Section 1.1</a>"##
    );

    // `partnums` numbers parts whether or not `sectnums` is set.
    let parts_only = |style: &str| book_with_part(style).replace(":sectnums:\n", "");
    assert_eq!(
        first_paragraph(&parts_only("full")),
        r##"see <a href="#p1">Part I, &#8220;Part One&#8221;</a> and <a href="#ch1"><em>First Chapter</em></a> and <a href="#s1">Inner</a>"##
    );
    assert_eq!(
        first_paragraph(&parts_only("short")),
        r##"see <a href="#p1">Part I</a> and <a href="#ch1"><em>First Chapter</em></a> and <a href="#s1">Inner</a>"##
    );

    // The numerals are Roman.
    let input = "= Book\n:doctype: book\n:partnums:\n:xrefstyle: short\n\n\
        [#p1]\n= One\n\n== A\n\n[#p2]\n= Two\n\n== B\n\n\
        [#p3]\n= Three\n\n== C\n\n[#p4]\n= Four\n\n== D\n\n\
        see <<p1>> and <<p2>> and <<p3>> and <<p4>>\n";
    assert_eq!(
        first_paragraph(input),
        r##"see <a href="#p1">Part I</a> and <a href="#p2">Part II</a> and <a href="#p3">Part III</a> and <a href="#p4">Part IV</a>"##
    );

    // A part written while `partnums` is unset has no number and does not count
    // toward the numerals of the parts after it.
    let input = "= Book\n:doctype: book\n:partnums:\n:xrefstyle: full\n\n\
        [#p1]\n= Part One\n\n== Ch A\n\n:partnums!:\n\n\
        [#p2]\n= Part Two\n\n== Ch B\n\n:partnums:\n\n\
        [#p3]\n= Part Three\n\n== Ch C\n\n\
        see <<p1>> and <<p2>> and <<p3>>\n";
    assert_eq!(
        first_paragraph(input),
        r##"see <a href="#p1">Part I, &#8220;Part One&#8221;</a> and <a href="#p2">Part Two</a> and <a href="#p3">Part II, &#8220;Part Three&#8221;</a>"##
    );
}

#[test]
fn unnumbered_chapter_title_is_emphasized() {
    // A chapter written while `sectnums` is unset has no number, but its title
    // is still emphasized whatever the `xrefstyle`. Without one, it is plain.
    let input = "= Book\n:doctype: book\n\n[#ch1]\n== First Chapter\n\n\
        see <<ch1>> and xref:ch1[xrefstyle=full] and xref:ch1[xrefstyle=short] \
        and xref:ch1[xrefstyle=basic]\n";
    assert_eq!(
        first_paragraph(input),
        r##"see <a href="#ch1">First Chapter</a> and <a href="#ch1"><em>First Chapter</em></a> and <a href="#ch1"><em>First Chapter</em></a> and <a href="#ch1"><em>First Chapter</em></a>"##
    );
}

#[test]
fn chapter_refsig_customizes_chapters() {
    let input = |style: &str, refsigs: &str| {
        book_with_part(style).replace(":partnums:\n", &format!(":partnums:\n{refsigs}\n"))
    };

    // Each signifier can be replaced ...
    let custom = ":chapter-refsig: Chap.\n:part-refsig: Pt.";
    assert_eq!(
        first_paragraph(&input("full", custom)),
        r##"see <a href="#p1">Pt. I, &#8220;Part One&#8221;</a> and <a href="#ch1">Chap. 1, <em>First Chapter</em></a> and <a href="#s1">Section 1.1, &#8220;Inner&#8221;</a>"##
    );
    assert_eq!(
        first_paragraph(&input("short", custom)),
        r##"see <a href="#p1">Pt. I</a> and <a href="#ch1">Chap. 1</a> and <a href="#s1">Section 1.1</a>"##
    );

    // ... or unset, which drops the word and leaves the number.
    assert_eq!(
        first_paragraph(&input("full", ":!chapter-refsig:")),
        r##"see <a href="#p1">Part I, &#8220;Part One&#8221;</a> and <a href="#ch1">1, <em>First Chapter</em></a> and <a href="#s1">Section 1.1, &#8220;Inner&#8221;</a>"##
    );
    assert_eq!(
        first_paragraph(&input("short", ":!chapter-refsig:")),
        r##"see <a href="#p1">Part I</a> and <a href="#ch1">1</a> and <a href="#s1">Section 1.1</a>"##
    );
    assert_eq!(
        first_paragraph(&input("full", ":!part-refsig:")),
        r##"see <a href="#p1">I, &#8220;Part One&#8221;</a> and <a href="#ch1">Chapter 1, <em>First Chapter</em></a> and <a href="#s1">Section 1.1, &#8220;Inner&#8221;</a>"##
    );
    assert_eq!(
        first_paragraph(&input("short", ":!part-refsig:")),
        r##"see <a href="#p1">I</a> and <a href="#ch1">Chapter 1</a> and <a href="#s1">Section 1.1</a>"##
    );
}

#[test]
fn book_chapter_with_explicit_reftext_has_no_signifier() {
    // An explicit reftext, from a `reftext` attribute or an anchor above or in
    // the heading, is used verbatim. An embedded anchor with no reftext still
    // leaves the chapter its signifier.
    let input = "= Book\n:doctype: book\n:sectnums:\n:partnums:\n:xrefstyle: full\n\n\
        [#p1,reftext=The Part]\n= Part One\n\n\
        [#ch1,reftext=The Chapter]\n== First Chapter\n\n\
        [[ch2,Chapter Two]]\n== Second Chapter\n\n\
        == Third Chapter [[ch3,The Third]]\n\n\
        == Fourth Chapter [[ch4]]\n\n\
        see <<p1>> and <<ch1>> and <<ch2>> and <<ch3>> and <<ch4>>\n";
    assert_eq!(
        first_paragraph(input),
        r##"see <a href="#p1">The Part</a> and <a href="#ch1">The Chapter</a> and <a href="#ch2">Chapter Two</a> and <a href="#ch3">The Third</a> and <a href="#ch4">Chapter 4, <em>Fourth Chapter</em></a>"##
    );
}

#[test]
fn book_special_sections() {
    let input = |sectnums: &str, style: &str| {
        format!(
            "= Book\n:doctype: book\n:sectnums: {sectnums}\n:xrefstyle: {style}\n\n\
             [preface#pre]\n== Preface\n\n[abstract#abs]\n== Abstract\n\n\
             [#ch1]\n== First Chapter\n\n[glossary#glo]\n== Glossary\n\n\
             see <<pre>> and <<abs>> and <<ch1>> and <<glo>>\n"
        )
    };

    // An `abstract` section in a book is a chapter. The other special sections
    // are not numbered by a plain `sectnums`, so they show their titles.
    assert_eq!(
        first_paragraph(&input("", "full")),
        r##"see <a href="#pre">Preface</a> and <a href="#abs">Chapter 1, <em>Abstract</em></a> and <a href="#ch1">Chapter 2, <em>First Chapter</em></a> and <a href="#glo">Glossary</a>"##
    );

    // `sectnums: all` numbers them too. A special section takes its signifier
    // from `<style>-refsig`, which is not set by default, so it shows its
    // number alone.
    assert_eq!(
        first_paragraph(&input("all", "full")),
        r##"see <a href="#pre">1, &#8220;Preface&#8221;</a> and <a href="#abs">Chapter 2, <em>Abstract</em></a> and <a href="#ch1">Chapter 3, <em>First Chapter</em></a> and <a href="#glo">4, &#8220;Glossary&#8221;</a>"##
    );
    assert_eq!(
        first_paragraph(&input("all", "short").replace(
            ":xrefstyle: short\n",
            ":xrefstyle: short\n:preface-refsig: Preface\n"
        )),
        r##"see <a href="#pre">Preface 1</a> and <a href="#abs">Chapter 2</a> and <a href="#ch1">Chapter 3</a> and <a href="#glo">4</a>"##
    );
    assert_eq!(
        first_paragraph(&input("all", "basic")),
        r##"see <a href="#pre">Preface</a> and <a href="#abs"><em>Abstract</em></a> and <a href="#ch1"><em>First Chapter</em></a> and <a href="#glo">Glossary</a>"##
    );
}

#[test]
fn book_sect_style_and_discrete_headings_are_not_chapters() {
    // A level-1 section styled `sect1` is a section, not a chapter.
    let input = "= Book\n:doctype: book\n:sectnums:\n:xrefstyle: full\n\n\
        [sect1#s]\n== Styled\n\n[#s1]\n=== Inner\n\n\
        see <<s>> and <<s1>>\n";
    assert_eq!(
        first_paragraph(input),
        r##"see <a href="#s">Section 1, &#8220;Styled&#8221;</a> and <a href="#s1">Section 1.1, &#8220;Inner&#8221;</a>"##
    );

    // A discrete heading is neither a part nor a chapter.
    let input = "= Book\n:doctype: book\n:sectnums:\n:partnums:\n:xrefstyle: full\n\n\
        [discrete#d0]\n= Floating Zero\n\n[discrete#d1]\n== Floating One\n\n\
        [#ch1]\n== First Chapter\n\n\
        see <<d0>> and <<d1>> and <<ch1>>\n";
    assert_eq!(
        first_paragraph(input),
        r##"see <a href="#d0">Floating Zero</a> and <a href="#d1">Floating One</a> and <a href="#ch1">Chapter 1, <em>First Chapter</em></a>"##
    );
}

#[test]
fn book_doctype_from_the_api() {
    let body = "= Book\n:sectnums:\n:partnums:\n:xrefstyle: full\n\n\
        [#p1]\n= Part One\n\n[#ch1]\n== First Chapter\n\n\
        see <<p1>> and <<ch1>>\n";
    let book = r##"see <a href="#p1">Part I, &#8220;Part One&#8221;</a> and <a href="#ch1">Chapter 1, <em>First Chapter</em></a>"##;
    let article = r##"see <a href="#p1">Part One</a> and <a href="#ch1">Section 1, &#8220;First Chapter&#8221;</a>"##;

    let parse = |doctype: &str, context: ModificationContext, input: &str| {
        rendered_paragraphs(
            &Parser::default()
                .with_intrinsic_attribute("doctype", doctype, context)
                .parse(input),
        )
    };

    // A `book` doctype set through the API works as the header entry does,
    // hard or soft.
    assert_eq!(parse("book", ModificationContext::ApiOnly, body), [book]);
    assert_eq!(parse("book", ModificationContext::Anywhere, body), [book]);

    // A soft API value gives way to the header's `:doctype:`; a hard one wins
    // over it.
    let with_header = |doctype: &str| {
        body.replace(
            ":sectnums:\n",
            &format!(":doctype: {doctype}\n:sectnums:\n"),
        )
    };
    assert_eq!(
        parse(
            "book",
            ModificationContext::Anywhere,
            &with_header("article")
        ),
        [article]
    );
    assert_eq!(
        parse(
            "article",
            ModificationContext::ApiOnly,
            &with_header("book")
        ),
        [article]
    );
}

#[test]
fn book_parts_in_an_asciidoc_table_cell() {
    // A table cell is a nested document, which starts as an `article` ...
    let input = "= Book\n:doctype: book\n:partnums:\n:sectnums:\n:xrefstyle: full\n\n\
        [#p1]\n= Part One\n\n[#ch1]\n== First Chapter\n\n\
        |===\na|\n[#cs]\n== Cell Section\n\nSee <<cs>>.\n|===\n\n\
        see <<p1>> and <<ch1>>\n";
    assert_eq!(
        all_paragraphs(input),
        [
            r##"See <a href="#cs">Section 1, &#8220;Cell Section&#8221;</a>."##,
            r##"see <a href="#p1">Part I, &#8220;Part One&#8221;</a> and <a href="#ch1">Chapter 1, <em>First Chapter</em></a>"##,
        ]
    );

    // ... but can declare itself a book. Its parts are then numbered from `I`,
    // and they do not count toward the numerals of the enclosing book's parts.
    let input = "= Book\n:doctype: book\n:partnums:\n:sectnums:\n:xrefstyle: full\n\n\
        [#p1]\n= Part One\n\n[#ch1]\n== First Chapter\n\n\
        |===\na|\n= Cell Doc\n:doctype: book\n:partnums:\n\n\
        [#cp1]\n= Cell Part\n\nSee <<cp1>>.\n|===\n\n\
        [#p2]\n= Part Two\n\n[#ch2]\n== Second Chapter\n\n\
        see <<p1>> and <<ch1>> and <<p2>> and <<ch2>>\n";
    assert_eq!(
        all_paragraphs(input),
        [
            r##"See <a href="#cp1">Part I, &#8220;Cell Part&#8221;</a>."##,
            r##"see <a href="#p1">Part I, &#8220;Part One&#8221;</a> and <a href="#ch1">Chapter 1, <em>First Chapter</em></a> and <a href="#p2">Part II, &#8220;Part Two&#8221;</a> and <a href="#ch2">Chapter 2, <em>Second Chapter</em></a>"##,
        ]
    );
}

/// Parses `input` and returns the rendered text of every paragraph in document
/// order, including those in AsciiDoc table cells.
fn all_paragraphs(input: &str) -> Vec<String> {
    let doc = Parser::default().parse(input);
    doc.find_blocks(
        &crate::blocks::BlockSelector::new()
            .context("paragraph")
            .traverse_documents(true),
    )
    .filter_map(|block| match block {
        crate::blocks::Block::Simple(simple) => Some(simple.content().rendered().to_string()),
        _ => None,
    })
    .collect()
}

// The tests below cover `sectnumlevels`, which limits only which headings show
// their number: a cross reference to a section deeper than it still shows the
// section's number, as Asciidoctor numbers every section from `sectnums` alone.
// Each expected value is Asciidoctor 2.0.26's output for the same input
// (`asciidoctor -e`).

/// Returns the section numbers that the headings of `input` show, in document
/// order (`None` for a heading that shows none).
fn heading_numbers(input: &str) -> Vec<Option<String>> {
    let doc = Parser::default().parse(input);
    doc.find_blocks(&crate::blocks::BlockSelector::new().context("section"))
        .map(|block| match block {
            crate::blocks::Block::Section(section) => {
                section.section_number().map(ToString::to_string)
            }
            other => panic!("Expected section: {other:#?}"),
        })
        .collect()
}

#[test]
fn xrefstyle_ignores_sectnumlevels() {
    let input = |levels: &str, style: &str| {
        format!(
            "= Article\n:sectnums:\n:sectnumlevels: {levels}\n:xrefstyle: {style}\n\n\
             [#s1]\n== First\n\n[#s11]\n=== Inner\n\n\
             see <<s1>> and <<s11>>\n"
        )
    };

    // `Inner` is too deep for `sectnumlevels: 1`, so its heading shows no
    // number, but a cross reference to it does.
    assert_eq!(
        first_paragraph(&input("1", "full")),
        r##"see <a href="#s1">Section 1, &#8220;First&#8221;</a> and <a href="#s11">Section 1.1, &#8220;Inner&#8221;</a>"##
    );
    assert_eq!(
        heading_numbers(&input("1", "full")),
        [Some("1".to_owned()), None]
    );

    // So does every section under `sectnumlevels: 0`, whose headings show none.
    assert_eq!(
        first_paragraph(&input("0", "short")),
        r##"see <a href="#s1">Section 1</a> and <a href="#s11">Section 1.1</a>"##
    );
    assert_eq!(heading_numbers(&input("0", "short")), [None, None]);

    // And under a negative `sectnumlevels`.
    assert_eq!(
        first_paragraph(&input("-1", "full")),
        r##"see <a href="#s1">Section 1, &#8220;First&#8221;</a> and <a href="#s11">Section 1.1, &#8220;Inner&#8221;</a>"##
    );

    // At every section level.
    let input = "= Article\n:sectnums:\n:sectnumlevels: 0\n:xrefstyle: short\n\n\
        [#a]\n== A\n\n[#b]\n=== B\n\n[#c]\n==== C\n\n[#d]\n===== D\n\n[#e]\n====== E\n\n\
        see <<a>>, <<b>>, <<c>>, <<d>>, <<e>>\n";
    assert_eq!(
        first_paragraph(input),
        r##"see <a href="#a">Section 1</a>, <a href="#b">Section 1.1</a>, <a href="#c">Section 1.1.1</a>, <a href="#d">Section 1.1.1.1</a>, <a href="#e">Section 1.1.1.1.1</a>"##
    );
}

#[test]
fn book_xrefstyle_ignores_sectnumlevels() {
    // Under `sectnumlevels: 0`, no chapter or section heading shows a number,
    // but a cross reference to one does.
    let input = "= Book\n:doctype: book\n:sectnums:\n:sectnumlevels: 0\n:xrefstyle: full\n\n\
        [#ch1]\n== First Chapter\n\n[#s1]\n=== Inner\n\n\
        see <<ch1>> and <<s1>> and xref:ch1[xrefstyle=short] and xref:s1[xrefstyle=short] \
        and xref:ch1[xrefstyle=basic] and xref:s1[xrefstyle=basic]\n";
    assert_eq!(
        first_paragraph(input),
        r##"see <a href="#ch1">Chapter 1, <em>First Chapter</em></a> and <a href="#s1">Section 1.1, &#8220;Inner&#8221;</a> and <a href="#ch1">Chapter 1</a> and <a href="#s1">Section 1.1</a> and <a href="#ch1"><em>First Chapter</em></a> and <a href="#s1">Inner</a>"##
    );
    assert_eq!(heading_numbers(input), [None, None]);

    // A part, numbered by `partnums`, is unaffected.
    let input = "= Book\n:doctype: book\n:sectnums:\n:partnums:\n:sectnumlevels: 0\n\
        :xrefstyle: full\n\n\
        [#p1]\n= Part One\n\n[#ch1]\n== First Chapter\n\n[#s1]\n=== Inner\n\n\
        see <<p1>> and <<ch1>> and <<s1>>\n";
    assert_eq!(
        first_paragraph(input),
        r##"see <a href="#p1">Part I, &#8220;Part One&#8221;</a> and <a href="#ch1">Chapter 1, <em>First Chapter</em></a> and <a href="#s1">Section 1.1, &#8220;Inner&#8221;</a>"##
    );

    // So is a special section that `sectnums: all` numbers.
    let input = "= Book\n:doctype: book\n:sectnums: all\n:sectnumlevels: 0\n:xrefstyle: full\n\n\
        [preface#pre]\n== Preface\n\n[#pres]\n=== Pre Sub\n\n\
        [#ch1]\n== First Chapter\n\n[glossary#gl]\n== Glossary\n\n\
        see <<pre>> and <<pres>> and <<ch1>> and <<gl>>\n";
    assert_eq!(
        first_paragraph(input),
        r##"see <a href="#pre">1, &#8220;Preface&#8221;</a> and <a href="#pres">Section 1.1, &#8220;Pre Sub&#8221;</a> and <a href="#ch1">Chapter 2, <em>First Chapter</em></a> and <a href="#gl">3, &#8220;Glossary&#8221;</a>"##
    );
}

#[test]
fn xrefstyle_ignores_a_body_sectnumlevels() {
    // A body entry that lowers `sectnumlevels`, then unsets it, changes which
    // headings show their number (`D` shows none), not the cross references.
    let input = "= Article\n:sectnums:\n:xrefstyle: full\n\n\
        [#a]\n== A\n\n[#b]\n=== B\n\n:sectnumlevels: 1\n\n\
        [#c]\n== C\n\n[#d]\n=== D\n\n:sectnumlevels!:\n\n[#e]\n=== E\n\n\
        see <<a>>, <<b>>, <<c>>, <<d>>, <<e>>\n";
    assert_eq!(
        first_paragraph(input),
        r##"see <a href="#a">Section 1, &#8220;A&#8221;</a>, <a href="#b">Section 1.1, &#8220;B&#8221;</a>, <a href="#c">Section 2, &#8220;C&#8221;</a>, <a href="#d">Section 2.1, &#8220;D&#8221;</a>, <a href="#e">Section 2.2, &#8220;E&#8221;</a>"##
    );

    // A body entry that raises it: `B`'s heading shows no number, but `B` is
    // numbered, so `C` is `1.1.1`.
    let input = "= Article\n:sectnums:\n:sectnumlevels: 1\n:xrefstyle: full\n\n\
        [#a]\n== A\n\n[#b]\n=== B\n\n:sectnumlevels: 3\n\n\
        [#c]\n==== C\n\n[#b2]\n=== B2\n\n\
        see <<a>>, <<b>>, <<c>>, <<b2>>\n";
    assert_eq!(
        first_paragraph(input),
        r##"see <a href="#a">Section 1, &#8220;A&#8221;</a>, <a href="#b">Section 1.1, &#8220;B&#8221;</a>, <a href="#c">Section 1.1.1, &#8220;C&#8221;</a>, <a href="#b2">Section 1.2, &#8220;B2&#8221;</a>"##
    );
}

#[test]
fn xrefstyle_number_of_a_deep_section() {
    // A section written before `sectnums` is set has no number, so it leaves a
    // blank component in the numbers of its subsections, shown or not.
    let input = "= Article\n:sectnumlevels: 1\n:xrefstyle: full\n\n\
        [#a]\n== A\n\n:sectnums:\n\n[#b]\n=== B\n\n[#c]\n==== C\n\n[#b2]\n=== B2\n\n\
        see <<a>>, <<b>>, <<c>>, <<b2>>\n";
    assert_eq!(
        first_paragraph(input),
        r##"see <a href="#a">A</a>, <a href="#b">Section .1, &#8220;B&#8221;</a>, <a href="#c">Section .1.1, &#8220;C&#8221;</a>, <a href="#b2">Section .2, &#8220;B2&#8221;</a>"##
    );
    assert_eq!(heading_numbers(input), [None, None, None, None]);

    // An appendix subsection extends the appendix letter.
    let input = "= Article\n:sectnums:\n:sectnumlevels: 1\n:xrefstyle: full\n\n\
        [#a]\n== A\n\n[appendix#app]\n== App\n\n[#asub]\n=== Sub\n\n[#asubsub]\n==== SubSub\n\n\
        see <<a>>, <<app>>, <<asub>>, <<asubsub>>\n";
    assert_eq!(
        first_paragraph(input),
        r##"see <a href="#a">Section 1, &#8220;A&#8221;</a>, <a href="#app">Appendix A, <em>App</em></a>, <a href="#asub">Section A.1, &#8220;Sub&#8221;</a>, <a href="#asubsub">Section A.1.1, &#8220;SubSub&#8221;</a>"##
    );

    // An out-of-sequence section directly under the document is numbered as
    // its first child.
    let input = "= Article\n:sectnums:\n:sectnumlevels: 1\n:xrefstyle: full\n\n\
        [#deep]\n=== Deep\n\n[#deeper]\n==== Deeper\n\n[#one]\n== One\n\n\
        see <<deep>>, <<deeper>>, <<one>>\n";
    assert_eq!(
        first_paragraph(input),
        r##"see <a href="#deep">Section 1, &#8220;Deep&#8221;</a>, <a href="#deeper">Section 1.1, &#8220;Deeper&#8221;</a>, <a href="#one">Section 2, &#8220;One&#8221;</a>"##
    );
}

non_normative!(
    r##"
Only the aforementioned styles are provided out of the box.
Support for a custom formatting string is planned.
Refer to https://github.com/asciidoctor/asciidoctor/issues/2212[#2212^] for details.
Until then, you can implement custom formatting in a custom converter or overriding the xreftext method on the node.
"##
);
