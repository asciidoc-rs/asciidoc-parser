//! Interprets the target of a cross-reference.
//!
//! A cross-reference target is either a reference to something in the *current*
//! document (an ID or a reference text) or an [inter-document cross reference]:
//! a reference that names another document, optionally with a fragment
//! identifying an element inside it. Which of the two a target is depends on
//! whether it carries a `#`, whether it has a file extension, and — for the
//! `xref:` macro form only — whether that extension is an AsciiDoc one.
//!
//! A target that names a document brings its own destination with it, built
//! here from the path attributes in effect at the reference. That document may
//! turn out to be the one being parsed, in which case the reference points at
//! this document after all — see [`this_document_reference`].
//!
//! [inter-document cross reference]: https://docs.asciidoctor.org/asciidoc/latest/macros/inter-document-xref/

use crate::{
    Parser, Span,
    content::apply_reftext_subs_reporting,
    document::InterpretedValue,
    parser::{DerivedReference, TitleTiming, drop_anchor_tags},
};

/// The file extensions an AsciiDoc processor recognizes as AsciiDoc source.
///
/// A path bearing one of these extensions names an AsciiDoc document, so the
/// extension is replaced by the output file suffix when the target is rewritten
/// to an output path.
const ASCIIDOC_EXTENSIONS: [&str; 5] = [".adoc", ".asciidoc", ".asc", ".ad", ".txt"];

/// How a cross-reference target was interpreted.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) enum XrefTarget {
    /// A reference to the current document: the string is the ID (or reference
    /// text) to look up in the document's catalog.
    SameDocument(String),

    /// A reference to another document.
    OtherDocument {
        /// The document's path, with any AsciiDoc file extension already
        /// removed. Never empty.
        path: String,

        /// Whether the path names an AsciiDoc *source* document, i.e. whether
        /// its path is rewritten to an output path. `false` for a path that
        /// keeps a non-AsciiDoc extension (e.g. `refcard.pdf`), which is linked
        /// to as-is.
        source: bool,

        /// The fragment naming an element within that document, if the target
        /// carried one.
        fragment: Option<String>,
    },
}

/// Interprets the raw `target` of a cross-reference, mirroring Asciidoctor's
/// rules. `macro_form` distinguishes the `xref:target[]` macro from the
/// `<<target>>` shorthand: the two differ in how a target *without* a `#` is
/// read, and in which file extensions imply an AsciiDoc source document.
pub(super) fn interpret_xref_target(target: &str, macro_form: bool) -> XrefTarget {
    // A `#` immediately preceded by an `&` is part of a numeric character
    // reference (`&#8658;`), not a document/fragment separator. As in
    // Asciidoctor, only the *first* `#` is considered: if it is disqualified
    // this way, the target is read as if it had no `#` at all.
    let hash_index = target
        .find('#')
        .filter(|index| *index == 0 || !target[..*index].ends_with('&'));

    match hash_index {
        // `path#`, `path#fragment`: always an inter-document reference.
        Some(index) if index > 0 => {
            let (path, fragment) = target.split_at(index);
            let fragment = &fragment[1..];

            let (path, source) = strip_asciidoc_extension(path, macro_form);

            XrefTarget::OtherDocument {
                path: path.to_string(),
                source,
                fragment: if fragment.is_empty() {
                    None
                } else {
                    Some(fragment.to_string())
                },
            }
        }

        // `#fragment`: an explicit same-document reference.
        Some(_) => XrefTarget::SameDocument(target[1..].to_string()),

        // No `#`. The shorthand form always reads the target as an ID, even
        // when it contains a dot; the macro form reads a target with a file
        // extension as a path.
        None if macro_form => {
            if let Some(path) = target.strip_suffix(".adoc") {
                XrefTarget::OtherDocument {
                    path: path.to_string(),
                    source: true,
                    fragment: None,
                }
            } else if has_extension(target) {
                XrefTarget::OtherDocument {
                    path: target.to_string(),
                    source: false,
                    fragment: None,
                }
            } else {
                XrefTarget::SameDocument(target.to_string())
            }
        }

        None => XrefTarget::SameDocument(target.to_string()),
    }
}

/// Removes the AsciiDoc file extension from the path portion of an
/// inter-document target, reporting whether the path names an AsciiDoc source
/// document (and is therefore rewritten to an output path).
///
/// The two forms differ in which extensions count. The `xref:` macro recognizes
/// only `.adoc`; any *other* extension is preserved as-is (`refcard.pdf`
/// remains a link to the PDF), and an extensionless path is an AsciiDoc
/// document. The shorthand form, which reaches here only when the target
/// carries a `#`, treats every AsciiDoc extension as strippable and every other
/// path as an extensionless AsciiDoc document.
fn strip_asciidoc_extension(path: &str, macro_form: bool) -> (&str, bool) {
    if macro_form {
        match path.strip_suffix(".adoc") {
            Some(stem) => (stem, true),

            // A path that carries some other extension is a reference to that
            // file, not to an AsciiDoc source document.
            None => (path, !has_extension(path)),
        }
    } else if let Some(index) = path.rfind('.')
        && ASCIIDOC_EXTENSIONS.contains(&&path[index..])
    {
        // Only the extension itself is removed, so a path that contains a
        // period elsewhere (`using-.net-web-services.adoc`) keeps it.
        (&path[..index], true)
    } else {
        // Every other path is an AsciiDoc document named without its
        // extension, whatever it may contain.
        (path, true)
    }
}

/// Reports whether `path` ends in a file extension: a period in the last path
/// segment. A period in an earlier segment (`include.d/document`) is part of a
/// directory name, not an extension.
fn has_extension(path: &str) -> bool {
    match path.rfind('.') {
        Some(index) => !path[index..].contains('/'),
        None => false,
    }
}

/// The link text used for a reference to the current document that supplied
/// none and names no element within it, when the document has neither a
/// `reftext` nor a title to name it by, and no section to lend it one.
pub(crate) const SELF_REFERENCE_FALLBACK_TEXT: &str = "[^top]";

/// Builds the destination of a cross reference whose target names another
/// document.
///
/// The path is assembled from the document attributes in effect at the
/// reference: `relfileprefix` is prepended, and — for a path that names an
/// AsciiDoc source document — `relfilesuffix` (which falls back to
/// `outfilesuffix`) is appended in place of the extension that was stripped.
pub(super) fn other_document_reference(
    parser: &Parser,
    path: &str,
    source: bool,
    fragment: Option<&str>,
) -> DerivedReference {
    let prefix = parser
        .attribute_value("relfileprefix")
        .as_str()
        .unwrap_or_default()
        .to_string();

    // Asciidoctor reads `relfilesuffix` with `outfilesuffix` as the fallback
    // (`attributes.fetch 'relfilesuffix', outfilesuffix`): the attribute is
    // not predefined, so an unset `relfilesuffix` follows the output file's
    // extension (`.xml` for DocBook, say) rather than a fixed `.html`.
    let suffix = if source {
        match &*parser.attribute_value("relfilesuffix") {
            InterpretedValue::Value(suffix) => suffix.clone(),
            InterpretedValue::Set => String::new(),
            InterpretedValue::Unset => parser
                .attribute_value("outfilesuffix")
                .as_str()
                .unwrap_or_default()
                .to_string(),
        }
    } else {
        String::new()
    };

    let path = format!("{prefix}{path}{suffix}");

    let href = match fragment {
        Some(fragment) => format!("{path}#{fragment}"),
        None => path.clone(),
    };

    DerivedReference::new(href, path)
}

/// Builds the destination of a cross reference to the current document as a
/// whole: the top of this document, named by the document's `reftext` or, if it
/// has none, its title.
///
/// As in Asciidoctor's `Document#doctitle`, that is the `title` attribute while
/// it is set, then the title in the header, then the title of the first
/// section. An empty one of the first two still counts. The first section is
/// generally not known yet, so the reference is marked for the resolution pass
/// to give it that title (see `TitlePass` in `document::title_refs`). A heading
/// whose ID is generated from it is converted here and now, though: it can only
/// show a section that has been parsed in full, and keeps `[^top]` otherwise.
///
/// Every way of writing such a reference lands here — `<<#>>`, `xref:#[]`, and
/// an inter-document target that turns out to name this document (or a file
/// included into it in full) — and Asciidoctor likewise converts them all
/// through one branch of `convert_inline_anchor`, which shows the root
/// document's `xreftext`. That text is *rendered* markup, not plain text: a
/// title's formatting, images, and passthrough content all carry through. The
/// one thing removed is an anchor (see below).
///
/// `root` is the content the reference is written in, where a warning raised
/// in building the text is reported.
pub(super) fn this_document_reference(root: Span<'_>, parser: &Parser) -> DerivedReference {
    let reftext = parser.document_reftext();

    // An empty `reftext` names nothing, so it falls through to the title just
    // as an unset one does. A `reftext` is shown with the reference text
    // substitutions applied, as wherever else Asciidoctor displays one. They
    // run each time the document is referenced, inside the build of the
    // content that refers to it, so a refusal for want of attribute-expansion
    // budget is reported as that build's diagnostic, at `root`.
    let reftext = reftext.as_deref().map(|reftext| {
        apply_reftext_subs_reporting(reftext, parser, |warning| {
            parser.record_builder_diagnostic(root, warning);
        })
    });

    // Without a `title` attribute, the title is the document's fully
    // substituted title, as its header left it, and not the `doctitle`
    // attribute, which holds the title with only the header substitutions
    // applied and which an entry in the body may change. Inside an AsciiDoc
    // table cell, the title is still that of the outermost document (see
    // `Parser::reference_title`).
    //
    // A reference that shows that title is marked as such, since resolving the
    // title's own cross-references changes the text to show.
    let attribute = reftext.or_else(|| parser.document_title_attribute());
    let shows_header_title = attribute.is_none() && parser.reference_title().is_some();
    let name = attribute.or_else(|| parser.reference_title().map(str::to_owned));

    let first_section = parser.title_freeze_state().first_section_text();
    let shows_first_section =
        name.is_none() && (first_section.is_some() || parser.title_timing() != TitleTiming::Parse);

    // The title carries real rendered markup, which is kept. An anchor is the
    // exception — a link, a live one from an autolinked bare URL, or a
    // footnote's own reference — since it cannot nest inside this reference's
    // wrapping `<a>`: its tags are dropped and its text stays, mirroring the
    // `DropAnchorRx` Asciidoctor applies to this text (and that
    // `render_xref` applies to a resolved reference's text). This is not the
    // tag-stripping `sanitize_title` performs, which Asciidoctor reserves for
    // contexts that take no markup at all, such as the HTML `<title>`.
    let text = name
        .as_deref()
        .or_else(|| first_section.filter(|_| parser.title_timing() == TitleTiming::Parse))
        .map(drop_anchor_tags)
        .unwrap_or_else(|| SELF_REFERENCE_FALLBACK_TEXT.to_string());

    let mut derived = DerivedReference::new("#".to_string(), text);
    derived.shows_first_section = shows_first_section;
    derived.shows_header_title = shows_header_title;
    derived
}

#[cfg(test)]
mod tests {
    use super::{XrefTarget, interpret_xref_target, this_document_reference};
    use crate::{Parser, Span, parser::ModificationContext};

    fn other(path: &str, source: bool, fragment: Option<&str>) -> XrefTarget {
        XrefTarget::OtherDocument {
            path: path.to_string(),
            source,
            fragment: fragment.map(str::to_string),
        }
    }

    #[test]
    fn shorthand_without_hash_is_same_document() {
        assert_eq!(
            interpret_xref_target("tigers", false),
            XrefTarget::SameDocument("tigers".to_string())
        );

        // Even a target that looks like a path is an ID in the shorthand form.
        assert_eq!(
            interpret_xref_target("tigers.adoc", false),
            XrefTarget::SameDocument("tigers.adoc".to_string())
        );
    }

    #[test]
    fn explicit_hash_prefix_is_same_document() {
        assert_eq!(
            interpret_xref_target("#tigers", false),
            XrefTarget::SameDocument("tigers".to_string())
        );

        assert_eq!(
            interpret_xref_target("#using-.net-web-services", true),
            XrefTarget::SameDocument("using-.net-web-services".to_string())
        );
    }

    #[test]
    fn shorthand_with_hash_is_inter_document() {
        assert_eq!(
            interpret_xref_target("tigers#", false),
            other("tigers", true, None)
        );

        assert_eq!(
            interpret_xref_target("tigers#about", false),
            other("tigers", true, Some("about"))
        );

        assert_eq!(
            interpret_xref_target("tigers.adoc#about", false),
            other("tigers", true, Some("about"))
        );

        // Only the trailing extension is removed.
        assert_eq!(
            interpret_xref_target("using-.net-web-services.adoc#", false),
            other("using-.net-web-services", true, None)
        );

        // A path with a non-AsciiDoc extension is still an AsciiDoc document in
        // the shorthand form.
        assert_eq!(
            interpret_xref_target("asciidoctor.1#", false),
            other("asciidoctor.1", true, None)
        );
    }

    #[test]
    fn macro_form_reads_extension_as_path() {
        assert_eq!(
            interpret_xref_target("tigers.adoc", true),
            other("tigers", true, None)
        );

        assert_eq!(
            interpret_xref_target("refcard.pdf", true),
            other("refcard.pdf", false, None)
        );

        // A period in an earlier path segment is not a file extension, so this
        // is an ID.
        assert_eq!(
            interpret_xref_target("sections.d/first", true),
            XrefTarget::SameDocument("sections.d/first".to_string())
        );
    }

    #[test]
    fn macro_form_with_hash_keeps_non_asciidoc_extension() {
        assert_eq!(
            interpret_xref_target("asciidoctor.1#", true),
            other("asciidoctor.1", false, None)
        );

        assert_eq!(
            interpret_xref_target("document#", true),
            other("document", true, None)
        );

        assert_eq!(
            interpret_xref_target("include.d/document#", true),
            other("include.d/document", true, None)
        );
    }

    #[test]
    fn hash_in_numeric_character_reference_is_not_a_separator() {
        // The character-replacement substitution runs before macros, so a
        // target written as `C++` arrives here carrying numeric character
        // references.
        assert_eq!(
            interpret_xref_target("C&#43;&#43;", true),
            XrefTarget::SameDocument("C&#43;&#43;".to_string())
        );

        assert_eq!(
            interpret_xref_target("Cub &#8658; Tiger", false),
            XrefTarget::SameDocument("Cub &#8658; Tiger".to_string())
        );

        // Only the first `#` decides: a later separator in a target that opens
        // with an entity is not reconsidered (matching Asciidoctor).
        assert_eq!(
            interpret_xref_target("&#43;.adoc#frag", false),
            XrefTarget::SameDocument("&#43;.adoc#frag".to_string())
        );
    }

    #[test]
    fn this_document_is_named_by_its_reftext_then_its_title() {
        // With neither, there is nothing to name the document by.
        let mut parser = Parser::default();
        assert_eq!(this_document_reference(Span::new(""), &parser).href, "#");
        assert_eq!(
            this_document_reference(Span::new(""), &parser).text,
            "[^top]"
        );

        parser.set_document_title(Some("Doc Title"));
        assert_eq!(
            this_document_reference(Span::new(""), &parser).text,
            "Doc Title"
        );

        // An empty `reftext` names nothing, so the title still wins.
        let mut parser =
            parser.with_intrinsic_attribute("reftext", "", ModificationContext::Anywhere);
        parser.set_document_title(Some("Doc Title"));
        assert_eq!(
            this_document_reference(Span::new(""), &parser).text,
            "Doc Title"
        );

        let parser =
            parser.with_intrinsic_attribute("reftext", "Ref Text", ModificationContext::Anywhere);

        assert_eq!(
            this_document_reference(Span::new(""), &parser).text,
            "Ref Text"
        );
    }

    #[test]
    fn this_document_is_not_named_by_its_doctitle_attribute() {
        // The `doctitle` attribute is not the document's title: an entry in
        // the body can set it in a document that has none.
        let parser = Parser::default().with_intrinsic_attribute(
            "doctitle",
            "Attribute",
            ModificationContext::Anywhere,
        );

        assert_eq!(
            this_document_reference(Span::new(""), &parser).text,
            "[^top]"
        );
    }

    #[test]
    fn this_document_title_keeps_its_markup_except_for_anchors() {
        let mut parser = Parser::default();

        parser.set_document_title(Some(
            r#"A  <strong>bold</strong> <a href="https://example.org">link</a> &amp; <span class="image"><img src="a.png" alt="a"></span>"#,
        ));

        assert_eq!(
            this_document_reference(Span::new(""), &parser).text,
            r#"A  <strong>bold</strong> link &amp; <span class="image"><img src="a.png" alt="a"></span>"#
        );

        // An empty title is a title all the same.
        parser.set_document_title(Some(""));
        assert_eq!(this_document_reference(Span::new(""), &parser).text, "");
    }

    /// A parser whose document has the title `rendered`: the title as the
    /// header renders it, which a reference to the document shows as it
    /// stands.
    fn titled(rendered: &str) -> Parser {
        let mut parser = Parser::default();
        parser.set_document_title(Some(rendered));
        parser
    }

    // The expected text in each of the tests below is the link text Asciidoctor
    // 2.0.26 gives `<<#>>` in a document with the title (or `reftext`) named in
    // the comment.

    #[test]
    fn this_document_keeps_the_markup_of_its_title() {
        // `= Doc *Title*`
        assert_eq!(
            this_document_reference(Span::new(""), &titled("Doc <strong>Title</strong>")).text,
            "Doc <strong>Title</strong>"
        );

        // `= Doc image:a.png[alt] end`
        assert_eq!(
            this_document_reference(
                Span::new(""),
                &titled(r#"Doc <span class="image"><img src="a.png" alt="alt"></span> end"#)
            )
            .text,
            r#"Doc <span class="image"><img src="a.png" alt="alt"></span> end"#
        );

        // `= Doc pass:[<b>raw</b>] Title`
        assert_eq!(
            this_document_reference(Span::new(""), &titled("Doc <b>raw</b> Title")).text,
            "Doc <b>raw</b> Title"
        );
    }

    #[test]
    fn this_document_keeps_the_escaped_special_characters_of_its_title() {
        // `= Doc & <Title>`: an escaped `<` is text, not a tag to remove.
        assert_eq!(
            this_document_reference(Span::new(""), &titled("Doc &amp; &lt;Title&gt;")).text,
            "Doc &amp; &lt;Title&gt;"
        );
    }

    #[test]
    fn this_document_drops_the_anchors_of_its_title_and_keeps_their_text() {
        // `= Links & Stuff at https://example.org`
        assert_eq!(
            this_document_reference(Span::new(""), &titled(
                r#"Links &amp; Stuff at <a href="https://example.org" class="bare">https://example.org</a>"#
            ))
            .text,
            "Links &amp; Stuff at https://example.org"
        );

        // `= Doc link:https://example.org[*Link*] end`: only the anchor goes;
        // the formatting inside it stays.
        assert_eq!(
            this_document_reference(
                Span::new(""),
                &titled(r#"Doc <a href="https://example.org"><strong>Link</strong></a> end"#)
            )
            .text,
            "Doc <strong>Link</strong> end"
        );

        // `= Doc footnote:[note] Title`
        assert_eq!(
            this_document_reference(Span::new(""), &titled(
                r##"Doc <sup class="footnote">[<a id="_footnoteref_1" class="footnote" href="#_footnotedef_1" title="View footnote.">1</a>]</sup> Title"##
            ))
            .text,
            r#"Doc <sup class="footnote">[1]</sup> Title"#
        );
    }

    #[test]
    fn this_document_shows_its_reftext_with_the_reftext_substitutions_applied() {
        let reftexted = |reftext: &str| {
            titled("Doc <strong>Title</strong>").with_intrinsic_attribute(
                "reftext",
                reftext,
                ModificationContext::Anywhere,
            )
        };

        // Quotes.
        assert_eq!(
            this_document_reference(Span::new(""), &reftexted("Ref *Text*")).text,
            "Ref <strong>Text</strong>"
        );

        // Special characters: `<Text>` is text to escape, not a tag to remove.
        assert_eq!(
            this_document_reference(Span::new(""), &reftexted("Ref & <Text>")).text,
            "Ref &amp; &lt;Text&gt;"
        );

        // Replacements.
        assert_eq!(
            this_document_reference(Span::new(""), &reftexted("Ref (C) -- Text...")).text,
            "Ref &#169;&#8201;&#8212;&#8201;Text&#8230;&#8203;"
        );

        // Macros are not among them, so a URL stays plain text.
        assert_eq!(
            this_document_reference(Span::new(""), &reftexted("See https://example.org")).text,
            "See https://example.org"
        );

        // A value an attribute entry set arrives with its special characters
        // already escaped; they are not escaped a second time.
        assert_eq!(
            this_document_reference(Span::new(""), &reftexted("Ref &amp; &lt;Entry&gt; *b*")).text,
            "Ref &amp; &lt;Entry&gt; <strong>b</strong>"
        );
    }

    #[test]
    fn substituting_a_reftext_leaves_no_warning_behind() {
        // The attribute list of the attributed quote names a missing
        // attribute, which the build that parses it reports under
        // `attribute-missing=warn`. Nothing in the document is at the offset
        // that report carries, so it is discarded.
        let parser = Parser::default()
            .with_intrinsic_attribute("attribute-missing", "warn", ModificationContext::Anywhere)
            .with_intrinsic_attribute(
                "reftext",
                "Ref [.{missing}]#styled#",
                ModificationContext::Anywhere,
            );

        let warnings_before = parser.substitution_warnings_len();

        assert_eq!(
            this_document_reference(Span::new(""), &parser).text,
            r#"Ref <span class="{missing}">styled</span>"#
        );

        assert_eq!(parser.substitution_warnings_len(), warnings_before);
    }
}
