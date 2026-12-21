use crate::tests::prelude::*;

track_file!("ref/asciidoc-lang/docs/modules/sections/pages/special-section-numbers.adoc");

non_normative!(
    r#"
= Number Special Sections

"#
);

/// Returns each section's number, in document order (`None` for an
/// unnumbered section).
fn section_numbers(input: &str) -> Vec<Option<String>> {
    let doc = Parser::default().parse(input);

    all_sections(&doc)
        .iter()
        .map(|section| section.section_number().map(|n| n.to_string()))
        .collect()
}

#[test]
fn special_sections_are_numbered_only_with_sectnums_all() {
    verifies!(
        r#"
Sections that are assigned a built-in special style aren't numbered by default.
To number regular sections as well as special sections, set `sectnums` and assign it a value of `all`.

[source]
----
= Title
:sectnums: all
----

"#
    );

    let body =
        "[preface]\n== Preface\n\n=== Scope\n\n== First\n\n[glossary]\n== Glossary\n\n== Second\n";

    // A bare `sectnums` numbers only the regular sections.
    assert_eq!(
        section_numbers(&format!("= Title\n:sectnums:\n\n{body}")),
        vec![None, None, Some("1".to_owned()), None, Some("2".to_owned())]
    );

    // `sectnums` set to `all` numbers the special sections as well.
    assert_eq!(
        section_numbers(&format!("= Title\n:sectnums: all\n\n{body}")),
        vec![
            Some("1".to_owned()),
            Some("1.1".to_owned()),
            Some("2".to_owned()),
            Some("3".to_owned()),
            Some("4".to_owned()),
        ]
    );
}

#[test]
fn appendix_numbers_are_not_affected_by_sectnums() {
    verifies!(
        r#"
The assignment of appendix numbers isn't affected by `sectnums` as their section title prefixes are controlled by the attribute xref:appendix.adoc#caption[appendix-caption].
"#
    );

    for sectnums in [":sectnums:", ":sectnums: all", ":!sectnums:"] {
        let doc = Parser::default().parse(&format!(
            "= Title\n{sectnums}\n\n[preface]\n== Preface\n\n[appendix]\n== Extra\n"
        ));

        let captions: Vec<Option<&str>> = all_sections(&doc).iter().map(|s| s.caption()).collect();

        assert_eq!(captions, vec![None, Some("Appendix A: ")], "{sectnums}");
    }
}

// A book part's heading is not numbered: `partnums` gives a part a Roman
// numeral only in the text of a cross reference to it (see
// `macros::xref_text_and_style`).
non_normative!(
    r#"
Book parts aren't numbered by `sectnums` either, instead, they're xref:part-numbers-and-labels.adoc[controlled by `partnums`].
"#
);
