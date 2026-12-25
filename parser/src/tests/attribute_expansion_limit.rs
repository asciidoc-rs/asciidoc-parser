//! Regression coverage for the document-wide attribute-expansion budget
//! (`max-attribute-expansion-size`, issue #1464).
//!
//! `max-attribute-value-size` caps each attribute value, which stops nested
//! attribute entries from expanding exponentially, but not how often a value is
//! referenced: a document of many references to one large attribute still
//! amplifies its input linearly. `max-attribute-expansion-size` (default
//! 64 MiB, API-only) bounds the total number of bytes attribute references
//! splice into one parse. Past it, a reference — and every one after it — stays
//! literal, with one
//! [`MaxAttributeExpansionExceeded`](WarningKind::MaxAttributeExpansionExceeded)
//! warning at the first reference refused.

use crate::{
    Parser,
    blocks::{FindBlocks, IsBlock},
    parser::{ExpansionCharge, ModificationContext},
    tests::prelude::rendered_paragraphs,
    warnings::WarningKind,
};

/// A parser whose attribute-expansion limit is `limit` bytes.
fn parser_with_limit(limit: &str) -> Parser {
    Parser::default().with_intrinsic_attribute(
        "max-attribute-expansion-size",
        limit,
        ModificationContext::ApiOnly,
    )
}

/// The byte offset of every
/// [`MaxAttributeExpansionExceeded`](WarningKind::MaxAttributeExpansionExceeded)
/// warning in `doc`, paired with the limit it reports.
fn expansion_warnings(doc: &crate::Document) -> Vec<(usize, usize)> {
    doc.warnings()
        .filter_map(|w| match &w.kind {
            WarningKind::MaxAttributeExpansionExceeded { limit } => {
                Some((w.location.byte_offset(), *limit))
            }
            _ => None,
        })
        .collect()
}

#[test]
fn the_default_limit_is_64_mib_in_every_safe_mode() {
    for mode in [
        crate::SafeMode::Unsafe,
        crate::SafeMode::Safe,
        crate::SafeMode::Server,
        crate::SafeMode::Secure,
    ] {
        let parser = Parser::default().with_safe_mode(mode);

        assert_eq!(
            parser
                .attribute_value("max-attribute-expansion-size")
                .as_str(),
            Some("67108864"),
            "under {mode:?}"
        );
    }
}

#[test]
fn references_past_the_limit_stay_literal_with_one_warning() {
    let source = ":big: 12345\n\n{big} {big} {big} {big}";
    let doc = parser_with_limit("10").parse(source);

    // Two five-byte values fit in ten bytes; the third would not, so it and
    // every later reference stay as written.
    assert_eq!(rendered_paragraphs(&doc), ["12345 12345 {big} {big}"]);

    // Warned once, at the first reference refused.
    let third = source.match_indices("{big}").nth(2).unwrap().0;
    assert_eq!(expansion_warnings(&doc), [(third, 10)]);
}

#[test]
fn a_long_value_is_charged_and_spliced_like_a_short_one() {
    // Past the length the scan keeps, a value is looked up again when it is
    // spliced; it must come out the same, and be charged the same.
    let long = "y".repeat(100);
    let source = format!(":long: {long}\n\n{{long}}|{{long}}|{{long}}");
    let doc = parser_with_limit("250").parse(&source);

    assert_eq!(
        rendered_paragraphs(&doc),
        [format!("{long}|{long}|{{long}}")]
    );
    assert_eq!(expansion_warnings(&doc).len(), 1);
}

#[test]
fn once_the_limit_is_reached_a_value_that_would_still_fit_is_refused_too() {
    let doc = parser_with_limit("10").parse(":a: 12345678\n:b: x\n\n{a} {a} {b}");

    assert_eq!(rendered_paragraphs(&doc), ["12345678 {a} {b}"]);
    assert_eq!(expansion_warnings(&doc).len(), 1);
}

#[test]
fn an_empty_value_costs_nothing_and_still_expands_once_the_limit_is_reached() {
    let doc = parser_with_limit("0").parse(":empty:\n:full: x\n\nx [{empty}] [{full}]");

    assert_eq!(rendered_paragraphs(&doc), ["x [] [{full}]"]);
}

#[test]
fn references_in_attribute_entries_are_charged_too() {
    // `b`'s definition splices `a` in twice, spending the whole budget, so the
    // paragraph's reference to `a` is refused.
    let doc = parser_with_limit("10").parse(":a: 12345\n:b: {a}{a}\n\n{b}|{a}");

    assert_eq!(doc.attribute_value("b").as_str(), Some("1234512345"));
    assert_eq!(rendered_paragraphs(&doc), ["{b}|{a}"]);
}

#[test]
fn a_zero_or_non_numeric_limit_permits_no_expansion() {
    for limit in ["0", "-5", "none"] {
        let doc = parser_with_limit(limit).parse(":a: x\n\n{a}");

        assert_eq!(rendered_paragraphs(&doc), ["{a}"], "limit {limit:?}");
        assert_eq!(
            expansion_warnings(&doc).first().map(|w| w.1),
            Some(0),
            "limit {limit:?}"
        );
    }
}

#[test]
fn an_empty_limit_permits_no_expansion() {
    let mut parser = Parser::default().with_intrinsic_attribute_bool(
        "max-attribute-expansion-size",
        true,
        ModificationContext::ApiOnly,
    );

    let doc = parser.parse(":a: x\n\n{a}");

    assert_eq!(rendered_paragraphs(&doc), ["{a}"]);
    assert_eq!(parser.attribute_expansion_limit(), Some(0));
}

#[test]
fn unsetting_the_attribute_removes_the_limit() {
    let mut parser = Parser::default().with_intrinsic_attribute_bool(
        "max-attribute-expansion-size",
        false,
        ModificationContext::ApiOnly,
    );

    let doc = parser.parse(":a: 12345\n\n{a} {a}");

    assert_eq!(rendered_paragraphs(&doc), ["12345 12345"]);
    assert!(expansion_warnings(&doc).is_empty());
    assert_eq!(parser.attribute_expansion_limit(), None);
}

#[test]
fn a_document_cannot_raise_or_remove_its_own_limit() {
    for entry in [
        ":max-attribute-expansion-size: 1000000",
        ":max-attribute-expansion-size!:",
    ] {
        let source = format!("{entry}\n:big: 12345\n\n{{big}} {{big}} {{big}}");
        let doc = parser_with_limit("10").parse(&source);

        assert_eq!(
            rendered_paragraphs(&doc),
            ["12345 12345 {big}"],
            "entry {entry:?}"
        );

        assert!(
            doc.warnings()
                .any(|w| matches!(w.kind, WarningKind::AttributeValueIsLocked { .. })),
            "entry {entry:?}"
        );
    }

    // Nor the built-in default, which is just as API-only.
    let doc = Parser::default().parse(":max-attribute-expansion-size!:\n\ntext");
    assert!(
        doc.warnings()
            .any(|w| matches!(w.kind, WarningKind::AttributeValueIsLocked { .. }))
    );
}

#[test]
fn a_reused_parser_starts_each_parse_with_the_whole_budget() {
    let mut parser = parser_with_limit("10");
    let source = ":big: 12345\n\n{big} {big} {big}";

    for _ in 0..2 {
        let doc = parser.parse(source);

        assert_eq!(rendered_paragraphs(&doc), ["12345 12345 {big}"]);
        assert_eq!(expansion_warnings(&doc).len(), 1);
    }
}

#[test]
fn an_attribute_list_reference_is_charged_through_the_string_pipeline() {
    // A block attribute list is substituted by the string-based attribute
    // replacer rather than the inline builder; it draws on the same budget.
    // `{e}` is empty, so it costs nothing and still expands; both `{r}`s are
    // refused, the first with the warning and the second silently.
    let source = ":e:\n:r: wide\n\n[role={e}{r}{r}]\ntext";
    let doc = parser_with_limit("3").parse(source);

    let block = doc.child_blocks().next().unwrap();
    assert_eq!(block.roles(), ["{r}{r}"]);

    assert_eq!(expansion_warnings(&doc).len(), 1);
}

#[test]
fn a_warning_lost_inside_an_inline_build_is_still_reported() {
    // Under `subs=quotes` the attributes step does not run, so the quoted
    // text's attribute list expands `{t}` itself (as Asciidoctor's
    // `parse_quoted_text_attributes` does), from inside the inline build,
    // whose incidental warnings are discarded. The document still says the
    // limit was reached, at its own start.
    let doc = parser_with_limit("0").parse(":t: Text\n\n[subs=quotes]\n[.{t}]#hi#");

    assert_eq!(
        rendered_paragraphs(&doc),
        [r#"<span class="{t}">hi</span>"#]
    );
    assert_eq!(expansion_warnings(&doc), [(0, 0)]);
}

#[test]
fn an_inline_macro_attribute_list_spends_nothing_of_its_own() {
    // Under `subs=macros` the attributes step does not run, and an inline
    // macro's attribute list substitutes nothing of its own (Asciidoctor
    // 2.0.26 renders `{t}` here), so there is no expansion to refuse.
    let doc = parser_with_limit("0")
        .parse(":t: Text\n\n[subs=macros]\nlink:https://example.com[{t},role=x]");

    assert_eq!(
        rendered_paragraphs(&doc),
        [r#"<a href="https://example.com" class="x">{t}</a>"#]
    );
    assert!(expansion_warnings(&doc).is_empty());
}

/// Where each
/// [`MaxAttributeExpansionExceeded`](WarningKind::MaxAttributeExpansionExceeded)
/// warning in `doc` is reported: the text it points at, and its line.
fn expansion_warning_locations(doc: &crate::Document) -> Vec<(String, usize)> {
    doc.warnings()
        .filter(|w| matches!(w.kind, WarningKind::MaxAttributeExpansionExceeded { .. }))
        .map(|w| (w.location.data().to_owned(), w.location.line()))
        .collect()
}

// An explicit reference text is substituted when its ID is registered, and
// the attribute list of an attributed quote in it (`[.{role}]#styled#`)
// expands its own references then. In each test below that is the first
// expansion past the limit: the reference text keeps `{role}`, every later
// reference stays literal too, and the one warning is reported at the element
// the reference text names, not at an offset into the reference text. (`\{`
// keeps the reference out of the block attribute list's own pass. Without a
// limit, each document gives `<span class="wide">styled</span>`, as in
// Asciidoctor 2.0.26.)

#[test]
fn a_refusal_in_a_document_reference_text_is_reported_at_the_header() {
    let doc = parser_with_limit("1")
        .with_intrinsic_attribute(
            "reftext",
            "[.{role}]#styled#",
            ModificationContext::Anywhere,
        )
        .with_intrinsic_attribute("role", "wide", ModificationContext::Anywhere)
        .parse("[#docid]\n= Doc Title\n\nsee <<docid>> and {role}");

    assert_eq!(
        rendered_paragraphs(&doc),
        [r##"see <a href="#docid"><span class="{role}">styled</span></a> and {role}"##]
    );

    assert_eq!(
        expansion_warning_locations(&doc),
        [("[#docid]\n= Doc Title".to_owned(), 1)]
    );
}

#[test]
fn a_refusal_in_a_section_reference_text_is_reported_at_the_section() {
    let doc = parser_with_limit("1").parse(
        "= Doc Title\n:role: wide\n\n[#s1,reftext=\"[.\\{role}]#styled#\"]\n== Sect\n\nsee <<s1>> and {role}",
    );

    assert_eq!(
        rendered_paragraphs(&doc),
        [r##"see <a href="#s1"><span class="{role}">styled</span></a> and {role}"##]
    );

    // The span a duplicate ID on the section is reported at.
    assert_eq!(
        expansion_warning_locations(&doc),
        [(
            "[#s1,reftext=\"[.\\{role}]#styled#\"]\n== Sect\n".to_owned(),
            4
        )]
    );
}

#[test]
fn a_refusal_in_a_block_reference_text_is_reported_at_the_block() {
    let doc = parser_with_limit("1").parse(
        "= Doc Title\n:role: wide\n\n[#p1,reftext=\"[.\\{role}]#styled#\"]\nA para.\n\nsee <<p1>> and {role}",
    );

    assert_eq!(
        rendered_paragraphs(&doc),
        [
            "A para.",
            r##"see <a href="#p1"><span class="{role}">styled</span></a> and {role}"##
        ]
    );

    assert_eq!(
        expansion_warning_locations(&doc),
        [(
            "[#p1,reftext=\"[.\\{role}]#styled#\"]\nA para.".to_owned(),
            4
        )]
    );
}

#[test]
fn a_refusal_in_a_reference_to_the_document_is_reported_at_its_content() {
    // A reference to the whole document (`<<#>>`) substitutes the document's
    // reference text each time it is built, inside the build of the content it
    // is written in. The incidental warnings of that build are discarded, so
    // the refusal is reported as one of its own diagnostics, at the content.
    // (The later reference is in a paragraph of its own: one in the same
    // paragraph would be charged first, by the attributes step, which runs
    // before the macros step builds the reference.)
    let doc = parser_with_limit("1")
        .with_intrinsic_attribute(
            "reftext",
            "[.{role}]#styled#",
            ModificationContext::Anywhere,
        )
        .with_intrinsic_attribute("role", "wide", ModificationContext::Anywhere)
        .parse("= Doc Title\n\nsee <<#>>\n\nand {role}");

    assert_eq!(
        rendered_paragraphs(&doc),
        [
            r##"see <a href="#"><span class="{role}">styled</span></a>"##,
            "and {role}"
        ]
    );

    assert_eq!(
        expansion_warning_locations(&doc),
        [("see <<#>>".to_owned(), 3)]
    );
}

#[test]
fn a_rolled_back_look_ahead_refunds_what_it_spent() {
    let parser = parser_with_limit("10");

    // `with_intrinsic_attribute` does not run a parse, so resolve the limit
    // the way `parse_deferred` would before charging against it directly.
    let mut parser = parser;
    let _ = parser.parse("");

    assert_eq!(
        parser.charge_attribute_expansion(6),
        ExpansionCharge::Expand
    );

    let checkpoint = parser.look_ahead_checkpoint();

    assert!(matches!(
        parser.charge_attribute_expansion(6),
        ExpansionCharge::Refuse(Some(_))
    ));
    assert!(parser.attribute_expansion_exhausted());

    parser.roll_back_look_ahead(&checkpoint);

    // The refusal is undone, and the four bytes that were left still are.
    assert!(!parser.attribute_expansion_exhausted());
    assert_eq!(
        parser.charge_attribute_expansion(4),
        ExpansionCharge::Expand
    );
}

#[test]
fn a_displayed_counter_is_charged_like_a_reference() {
    // A counter advanced from an attribute value keeps that value's length,
    // so it amplifies just as a plain reference to it does. The third
    // five-byte value would pass the ten-byte limit, so that directive stays
    // literal (`counter2`, which displays nothing, costs nothing).
    let source = ":big: aaaaa\n\n{counter:big} {counter2:big} {counter:big} {counter:big}";
    let doc = parser_with_limit("10").parse(source);

    assert_eq!(rendered_paragraphs(&doc), ["aaaab  aaaad {counter:big}"]);

    let refused = source.rfind("{counter:big}").unwrap();
    assert_eq!(expansion_warnings(&doc), [(refused, 10)]);
}

#[test]
fn a_displayed_counter_is_charged_through_the_string_pipeline() {
    let source = ":big: aaaaa\n\n[role={counter:big}{counter:big}]\ntext";
    let doc = parser_with_limit("5").parse(source);

    let block = doc.child_blocks().next().unwrap();
    assert_eq!(block.roles(), ["aaaab{counter:big}"]);

    assert_eq!(expansion_warnings(&doc).len(), 1);
}

#[test]
fn references_are_charged_in_source_order() {
    // The inline builder rebuilds a span's content before the level that
    // holds it, but the budget is spent in the order the references appear:
    // the first `{a}` fits, and the later one, inside the span, does not.
    let source = ":a: abc\n\n{a} *{a}*";
    let doc = parser_with_limit("3").parse(source);

    assert_eq!(rendered_paragraphs(&doc), ["abc <strong>{a}</strong>"]);

    let second = source.rfind("{a}").unwrap();
    assert_eq!(expansion_warnings(&doc), [(second, 3)]);
}

#[test]
fn a_counter_nested_in_a_span_is_charged_in_source_order() {
    let source = ":n: aaa\n\n*{counter:n}* {counter:n}";
    let doc = parser_with_limit("3").parse(source);

    assert_eq!(
        rendered_paragraphs(&doc),
        ["<strong>aab</strong> {counter:n}"]
    );
}

#[test]
fn a_refusal_while_substituting_docinfo_is_reported() {
    use crate::{
        document::DocinfoLocation,
        parser::{DocinfoContext, DocinfoFileHandler},
    };

    #[derive(Debug)]
    struct Head;

    impl DocinfoFileHandler for Head {
        fn resolve_docinfo(&self, context: &DocinfoContext<'_>) -> Option<String> {
            (context.file_name() == "docinfo.html").then(|| "{name}".to_owned())
        }
    }

    // Docinfo is substituted after the body, on the same budget, and keeps
    // none of its warnings; the document still reports the refusal.
    let doc = parser_with_limit("0")
        .with_safe_mode(crate::SafeMode::Server)
        .with_primary_file_name("mydoc.adoc")
        .with_docinfo_file_handler(Head)
        .parse("= Doc\n:name: Value\n:docinfo: shared-head\n\nBody.");

    assert_eq!(doc.docinfo(DocinfoLocation::Head), "{name}");
    assert_eq!(expansion_warnings(&doc), [(0, 0)]);
}

#[test]
fn apply_substitutions_reads_the_current_limit() {
    use crate::content::SubstitutionGroup;

    let parser =
        parser_with_limit("0").with_intrinsic_attribute("a", "abc", ModificationContext::ApiOnly);

    // No parse has run, so nothing but the call itself resolves the limit.
    assert_eq!(
        parser.apply_substitutions("{a}", &SubstitutionGroup::Normal),
        "{a}"
    );

    let parser = parser.with_intrinsic_attribute(
        "max-attribute-expansion-size",
        "3",
        ModificationContext::ApiOnly,
    );

    // Each call has a budget of its own.
    for _ in 0..2 {
        assert_eq!(
            parser.apply_substitutions("{a}", &SubstitutionGroup::Normal),
            "abc"
        );
    }
}

#[test]
fn a_refusal_in_a_bibliography_label_is_reported_at_the_entry() {
    // The label is substituted as the reference text to register before the
    // entry's own text is rendered, so that is the first expansion refused.
    let doc = parser_with_limit("1")
        .with_intrinsic_attribute("role", "wide", ModificationContext::Anywhere)
        .parse("[bibliography]\n* [[[it,[.\\{role}]#styled#]]] Entry.\n\nsee <<it>>");

    assert_eq!(
        rendered_paragraphs(&doc),
        [
            r#"<a id="it"></a>[<span class="{role}">styled</span>] Entry."#,
            r##"see <a href="#it">[<span class="{role}">styled</span>]</a>"##,
        ]
    );

    let locations = expansion_warning_locations(&doc);
    assert_eq!(locations.len(), 1);
    assert_eq!(locations[0].1, 2);
}
