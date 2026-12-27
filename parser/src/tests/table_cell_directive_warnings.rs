//! Regression coverage for locating preprocessor-directive warnings that arise
//! inside an AsciiDoc table cell.
//!
//! A malformed/unterminated conditional (or a tag-filter diagnostic) produces
//! no output of its own, so it carries a pre-resolved `origin`. When such a
//! warning arises in a file that a document-level cell's directive *included*,
//! that origin names the real `(file, line)` and must survive the cell's
//! warning reconstruction — it must not be discarded and re-anchored to the
//! cell's own line.

use crate::{
    Parser, SafeMode, parser::SourceLine, tests::prelude::inline_file_handler::InlineFileHandler,
    warnings::WarningKind,
};

#[test]
fn conditional_warning_in_cell_included_content_keeps_its_origin() {
    // The document-level AsciiDoc cell's first line includes `inc.adoc`, whose
    // third line is a stray (unmatched) `endif`.
    let handler = InlineFileHandler::from_pairs([("inc.adoc", "line one\nline two\nendif::foo[]")]);

    let doc = Parser::default()
        .with_safe_mode(SafeMode::Server)
        .with_include_file_handler(handler)
        .parse("|===\na| include::inc.adoc[]\n|===");

    let unmatched: Vec<_> = doc
        .warnings()
        .filter(|w| {
            matches!(
                &w.kind,
                WarningKind::UnmatchedConditionalDirective { directive: d } if d == "endif::foo[]"
            )
        })
        .collect();

    assert_eq!(unmatched.len(), 1, "expected one unmatched-endif warning");

    // The origin points at the *included* file and line, not the cell's own
    // line.
    assert_eq!(
        unmatched[0].origin,
        Some(SourceLine::new_included(Some("inc.adoc".to_owned()), 3))
    );
}

#[test]
fn dropped_include_in_cell_is_located_at_its_own_line() {
    let doc = Parser::default()
        .with_safe_mode(SafeMode::Server)
        .parse("text\n\n|===\n|a\n\na|include::missing.adoc[opts=optional]\n|===");

    let origins = origins_of(
        &doc,
        |kind| matches!(kind, WarningKind::OptionalIncludeFileNotFound { target, .. } if target == "missing.adoc"),
    );

    assert_eq!(origins, [Some(SourceLine::new(None, 6))]);
}

/// The warnings of a parse that matches `kind`, with each one's origin.
fn origins_of(
    doc: &crate::Document,
    kind: impl Fn(&WarningKind) -> bool,
) -> Vec<Option<SourceLine>> {
    doc.warnings()
        .filter(|w| kind(&w.kind))
        .map(|w| w.origin.clone())
        .collect()
}

fn is_unterminated(warning: &WarningKind) -> bool {
    matches!(warning, WarningKind::UnterminatedDelimitedBlock)
}

/// A cell that holds a directive is parsed from its own preprocessed copy, and
/// the block warnings of that parse used to be dropped (or, in a debug build,
/// to panic). This is the input libFuzzer minimized it to (issue #1441).
#[test]
fn block_warning_in_preprocessed_cell_is_reported_issue_1441() {
    let doc = Parser::default().parse("|===\na|!===\ninclude::");

    // One for the outer table, one for the nested table in the cell.
    assert_eq!(origins_of(&doc, is_unterminated).len(), 2);
}

/// The nested table's warning is located at the document line it is on, not
/// at its line within the cell (issue #1441). (The escaped separator makes the
/// cell's text differ from its source, so the cell is parsed from its own copy
/// as one with a directive is.)
#[test]
fn block_warning_in_preprocessed_cell_has_document_origin_issue_1441() {
    let doc = Parser::default().parse("para\n\n|===\na|!===\n!x \\|\n|===");

    assert_eq!(
        origins_of(&doc, is_unterminated),
        [Some(SourceLine::new(None, 4))]
    );
}

/// A block warning raised in a file the cell included names that file and
/// line (issue #1441).
#[test]
fn block_warning_in_cell_included_content_names_the_file_issue_1441() {
    let handler = InlineFileHandler::from_pairs([("inc.adoc", "line one\n\n!===\nfoo")]);

    let doc = Parser::default()
        .with_safe_mode(SafeMode::Server)
        .with_include_file_handler(handler)
        .parse("|===\na| include::inc.adoc[]\n|===");

    assert_eq!(
        origins_of(&doc, is_unterminated),
        [Some(SourceLine::new_included(
            Some("inc.adoc".to_owned()),
            3
        ))]
    );
}

/// A substitution warning in a preprocessed cell was located at its line
/// within the cell rather than in the document. A cell nested in such a cell
/// is rebased through each enclosing cell in turn (issue #1441).
#[test]
fn substitution_warning_in_preprocessed_cell_has_document_origin_issue_1441() {
    let doc = Parser::default().parse(
        ":attribute-missing: warn\n\n|===\na|include::\n{nope}\n\n!===\na!include::\n{nope2}\n!===\n|===",
    );

    let missing = |name: &'static str| move |w: &WarningKind| matches!(w, WarningKind::SkippingReferenceToMissingAttribute { name: n } if n == name);

    assert_eq!(
        origins_of(&doc, missing("nope")),
        [Some(SourceLine::new(None, 5))]
    );

    assert_eq!(
        origins_of(&doc, missing("nope2")),
        [Some(SourceLine::new(None, 9))]
    );
}

fn is_include_not_found(warning: &WarningKind) -> bool {
    matches!(warning, WarningKind::IncludeFileNotFound { target } if target == "missing.adoc")
}

/// An unresolved include in a file the cell included names that file and the
/// line of the directive in it, however deep the file is included and whether
/// or not the cell is nested in another preprocessed cell (issue #1875).
#[test]
fn unresolved_include_in_cell_included_content_names_the_file_issue_1875() {
    for source in [
        "text\n\n|===\na|include::cell.adoc[]\n|===",
        "text\n\n|===\na|include::outer.adoc[]\n|===",
        "text\n\n|===\na|include::nested.adoc[]\n|===",
        "include::table.adoc[]",
    ] {
        let handler = InlineFileHandler::from_pairs([
            ("cell.adoc", "one\n\ntwo\n\ninclude::missing.adoc[]\n"),
            ("outer.adoc", "outer\n\ninclude::cell.adoc[]\n"),
            ("nested.adoc", "!===\na!include::cell.adoc[]\n!===\n"),
            ("table.adoc", "|===\na|include::cell.adoc[]\n|===\n"),
        ]);

        let doc = Parser::default()
            .with_safe_mode(SafeMode::Server)
            .with_include_file_handler(handler)
            .parse(source);

        assert_eq!(
            origins_of(&doc, is_include_not_found),
            [Some(SourceLine::new_included(
                Some("cell.adoc".to_owned()),
                5
            ))],
            "{source}"
        );
    }
}

/// An unresolved include on the cell's own line needs no origin: the warning's
/// location is that line.
#[test]
fn unresolved_include_in_cell_itself_is_located_by_its_span() {
    let doc = Parser::default()
        .with_safe_mode(SafeMode::Server)
        .parse("text\n\n|===\na|include::missing.adoc[]\n|===");

    let locations: Vec<_> = doc
        .warnings()
        .filter(|w| is_include_not_found(&w.kind))
        .map(|w| (w.location.line(), w.origin.clone()))
        .collect();

    assert_eq!(locations, [(4, None)]);
}

/// An encoding warning is located at the included content, and at the cell if
/// there is none.
#[test]
fn encoding_warning_in_cell_is_located_at_the_included_content() {
    for (content, origin) in [
        (
            "text",
            Some(SourceLine::new_included(Some("inc.adoc".to_owned()), 1)),
        ),
        ("", None),
    ] {
        let doc = Parser::default()
            .with_safe_mode(SafeMode::Server)
            .with_include_file_handler(InlineFileHandler::from_pairs([("inc.adoc", content)]))
            .parse("|===\na|include::inc.adoc[encoding=iso-8859-1]\n\nmore\n|===");

        assert_eq!(
            origins_of(&doc, |kind| matches!(
                kind,
                WarningKind::NonUtf8IncludeEncoding { .. }
            )),
            [origin]
        );
    }
}

/// A cell can include another part of the file it is in. A location in that
/// part must not be taken for one relative to the cell.
#[test]
fn warnings_in_cell_that_includes_its_own_file_keep_their_lines() {
    let handler = InlineFileHandler::from_pairs([(
        "f.adoc",
        "one\ninclude::missing.adoc[]\nendif::foo[]\n\n|===\na|include::f.adoc[lines=1..3]\n|===\n",
    )]);

    let doc = Parser::default()
        .with_safe_mode(SafeMode::Server)
        .with_include_file_handler(handler)
        .parse("text\n\ninclude::f.adoc[]\n");

    let line = |line| Some(SourceLine::new_included(Some("f.adoc".to_owned()), line));

    // The first of each comes from the root document's include.
    assert_eq!(origins_of(&doc, is_include_not_found), [None, line(2)]);

    assert_eq!(
        origins_of(&doc, |kind| matches!(
            kind,
            WarningKind::UnmatchedConditionalDirective { .. }
        )),
        [line(3), line(3)]
    );
}
