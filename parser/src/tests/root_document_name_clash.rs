//! Regression coverage for [issue #1872]: an included file can have the same
//! name as the root document (a host may resolve `include::index.adoc[]` in
//! `pages/index.adoc` to `partials/index.adoc`), so the parser must not use the
//! name to decide which of the two a line came from, and must let a host tell
//! them apart.
//!
//! [issue #1872]: https://github.com/asciidoc-rs/asciidoc-parser/issues/1872

use std::sync::{Arc, Mutex};

use crate::{
    HasSpan, Parser, SafeMode,
    blocks::FindBlocks,
    parser::{IncludeContext, IncludeFileHandler, IncludeResolution, SourceLine},
    tests::prelude::inline_file_handler::InlineFileHandler,
    warnings::WarningKind,
};

/// Parses `source` as a root document named `name`, with `files` to include.
fn parse<const N: usize>(
    name: &str,
    source: &str,
    files: [(&'static str, &'static str); N],
) -> crate::Document {
    Parser::default()
        .with_safe_mode(SafeMode::Server)
        .with_primary_file_name(name)
        .with_include_file_handler(InlineFileHandler::from_pairs(files))
        .parse(source)
}

fn root(file: &str, line: usize) -> SourceLine {
    SourceLine::new(Some(file.to_owned()), line)
}

fn included(file: &str, line: usize) -> SourceLine {
    SourceLine::new_included(Some(file.to_owned()), line)
}

/// The origin of the first line of each of the document's child blocks.
fn block_origins(doc: &crate::Document) -> Vec<SourceLine> {
    doc.child_blocks()
        .filter_map(|block| {
            let line = block.span().line();
            let origin = doc.origin_of(block.span());
            let source_line = doc.source_map().original_file_and_line(line)?;

            // Both lookups give the same answer.
            assert_eq!(origin.file, source_line.file.as_deref());
            assert_eq!(origin.line, source_line.line);
            assert_eq!(origin.included, source_line.included);

            Some(source_line)
        })
        .collect()
}

#[test]
fn source_map_tells_the_root_document_from_an_included_file() {
    let doc = parse(
        "index.adoc",
        "own first\n\ninclude::index.adoc[]\n\ninclude::data.txt[]\n\nown last\n",
        [
            ("index.adoc", "from partial\n\ninclude::nested.adoc[]\n"),
            ("nested.adoc", "nested\n"),
            ("data.txt", "data\n"),
        ],
    );

    assert_eq!(
        block_origins(&doc),
        [
            root("index.adoc", 1),
            included("index.adoc", 1),
            included("nested.adoc", 1),
            included("data.txt", 1),
            root("index.adoc", 7),
        ]
    );
}

#[test]
fn handler_can_tell_which_file_includes_the_target() {
    #[derive(Debug, Default)]
    struct Recording(Mutex<Vec<(String, Option<String>, bool)>>);

    impl IncludeFileHandler for Recording {
        fn resolve_target(&self, context: &IncludeContext<'_>) -> IncludeResolution {
            self.0.lock().unwrap().push((
                context.target().to_owned(),
                context.source().map(str::to_owned),
                context.source_is_included(),
            ));

            let content = match context.target() {
                "index.adoc" => "include::nested.adoc[]\n\n|===\na|include::in-cell.adoc[]\n|===\n",
                _ => "text\n",
            };

            IncludeResolution::Found(content.into())
        }
    }

    let handler = Arc::new(Recording::default());

    let _ = Parser::default()
        .with_safe_mode(SafeMode::Server)
        .with_primary_file_name("index.adoc")
        .with_include_file_handler(Arc::clone(&handler))
        .parse("include::index.adoc[]\n\ninclude::other.adoc[]\n");

    let source = Some("index.adoc".to_owned());

    assert_eq!(
        *handler.0.lock().unwrap(),
        [
            ("index.adoc".to_owned(), source.clone(), false),
            ("nested.adoc".to_owned(), source.clone(), true),
            ("other.adoc".to_owned(), source.clone(), false),
            // Table cells are preprocessed later, when the table is parsed.
            ("in-cell.adoc".to_owned(), source, true),
        ]
    );
}

#[test]
fn nested_include_is_resolved_against_the_directory_of_the_included_file() {
    // A target in the root document is not resolved against the directory of
    // the primary file name, but one in an included file is resolved against
    // the directory of that file, even if the names are the same.
    let doc = parse(
        "docs/index.adoc",
        "include::docs/index.adoc[]\n",
        [
            ("docs/index.adoc", "include::nested.adoc[]\n"),
            ("nested.adoc", "nested\n"),
        ],
    );

    assert_eq!(block_origins(&doc), [included("docs/nested.adoc", 1)]);
}

#[test]
fn include_in_a_cell_is_registered_relative_to_the_root_document() {
    let table = "|===\na|include::part.adoc[]\n|===\n";

    let doc = parse("index.adoc", table, [("part.adoc", "part\n")]);
    assert!(doc.catalog().was_included("part"));

    // The target is relative to the included file here, so it does not name a
    // file relative to the root document.
    let doc = parse(
        "index.adoc",
        "include::partials/index.adoc[]\n",
        [("partials/index.adoc", table), ("part.adoc", "part\n")],
    );
    assert!(doc.catalog().was_included("partials/index"));
    assert!(doc.catalog().was_included("partials/part"));
    assert!(!doc.catalog().was_included("part"));
}

#[test]
fn warning_in_a_file_that_a_cell_includes_keeps_its_line() {
    // The stray `endif` is on line 2 of the included file. That line must not
    // be taken for the second line of the cell, which would be line 5 of the
    // root document.
    let doc = parse(
        "index.adoc",
        "text\n\n|===\na|include::index.adoc[]\n|===\n",
        [("index.adoc", "one\nendif::foo[]\n")],
    );

    let origins: Vec<_> = doc
        .warnings()
        .filter(|w| matches!(w.kind, WarningKind::UnmatchedConditionalDirective { .. }))
        .map(|w| w.origin.clone())
        .collect();

    assert_eq!(origins, [Some(included("index.adoc", 2))]);
}

#[test]
fn unterminated_conditional_is_located_in_the_file_that_opens_it() {
    let doc = parse(
        "index.adoc",
        "include::index.adoc[]\n\nifdef::from-root[]\n",
        [("index.adoc", "one\n\nifndef::from-partial[]\n")],
    );

    let origins: Vec<_> = doc
        .warnings()
        .filter(|w| matches!(w.kind, WarningKind::UnterminatedConditionalDirective { .. }))
        .map(|w| w.origin.clone())
        .collect();

    assert_eq!(
        origins,
        [Some(included("index.adoc", 3)), Some(root("index.adoc", 3))]
    );
}
