use crate::tests::prelude::*;

track_file!("ref/asciidoc-lang/docs/modules/ROOT/pages/normalization.adoc");

// See additional test cases with more edge-case coverage in
// `tests/primitives/line.rs`.

non_normative!(
    r#"
= Normalization

When an AsciiDoc processor reads the AsciiDoc source, the first thing it does is normalize the lines.
(This operation can be performed up front or as each line is visited).

"#
);

#[test]
fn operations() {
    verifies!(
        r#"
Normalization consists of the following operations:

* Force the encoding to UTF-8 (An AsciiDoc processor always assumes the content is UTF-8 encoded)
* Strip trailing spaces from each line (including any end of line character)

This normalization is performed independent of any structured context.
It doesn't matter if the line is part of a literal block or a regular paragraph. All lines get normalized.

"#
    );

    // NOTE: The UTF-8 normalization is implicit as the asciidoc-parser crate
    // requires a Rust string slice as input, which is guaranteed to be UTF-8.

    let span = crate::Span::new("abc   ");
    let line = span.take_normalized_line();

    assert_eq!(
        line.after,
        Span {
            data: "",
            line: 1,
            col: 7,
            offset: 6
        }
    );

    assert_eq!(
        line.item,
        Span {
            data: "abc",
            line: 1,
            col: 1,
            offset: 0
        }
    );
}

#[test]
fn strips_trailing_lf() {
    // Should consume but not return \n.

    let span = crate::Span::new("abc  \ndef");
    let line = span.take_normalized_line();

    assert_eq!(
        line.after,
        Span {
            data: "def",
            line: 2,
            col: 1,
            offset: 6
        }
    );

    assert_eq!(
        line.item,
        Span {
            data: "abc",
            line: 1,
            col: 1,
            offset: 0
        }
    );
}

#[test]
fn strips_trailing_crlf() {
    // Should consume but not return \r\n.

    let span = crate::Span::new("abc  \r\ndef");
    let line = span.take_normalized_line();

    assert_eq!(
        line.after,
        Span {
            data: "def",
            line: 2,
            col: 1,
            offset: 7
        }
    );

    assert_eq!(
        line.item,
        Span {
            data: "abc",
            line: 1,
            col: 1,
            offset: 0
        }
    );
}

/// Parses `source` and returns the rendered content of its first block.
fn first_block_content(source: &str) -> String {
    let doc = Parser::default().parse(source);
    assert!(
        doc.warnings().next().is_none(),
        "{:#?}",
        doc.warnings().collect::<Vec<_>>()
    );
    doc.child_blocks()
        .next()
        .unwrap()
        .rendered_content()
        .unwrap()
        .to_string()
}

#[test]
fn verbatim_block_lines_are_normalized() {
    // "All lines get normalized", including those of a delimited verbatim,
    // passthrough or verse block, whose content is not otherwise trimmed.
    assert_eq!(first_block_content("----\na  \nb\t\n----"), "a\nb");
    assert_eq!(first_block_content("....\na  \nb\n...."), "a\nb");
    assert_eq!(first_block_content("```\na \t \nb\n```"), "a\nb");
    assert_eq!(first_block_content("++++\n<b>a</b>  \n++++"), "<b>a</b>");
    assert_eq!(first_block_content("[stem]\n++++\nx^2  \n++++"), "x^2");

    // A callout followed by trailing spaces is still a callout.
    let doc = Parser::default()
        .parse("[source,ruby]\n----\nputs 1 # <1>  \nputs 2 # <2>\n----\n<1> one\n<2> two");
    assert!(
        doc.warnings().next().is_none(),
        "{:#?}",
        doc.warnings().collect::<Vec<_>>()
    );
    let listing = doc
        .child_blocks()
        .next()
        .unwrap()
        .rendered_content()
        .unwrap();
    assert!(
        !listing.contains("&lt;1&gt;") && !listing.contains("  \n"),
        "{listing:?}"
    );

    // A hard line break in a verse block is still recognized.
    assert_eq!(
        first_block_content("[verse]\n____\none +  \ntwo\n____"),
        "one<br>\ntwo"
    );

    // A closing delimiter followed by a tab still closes the block.
    assert_eq!(first_block_content("----\na\n----\t\n\nb"), "a");
}

#[test]
fn trailing_whitespace_does_not_change_how_a_line_is_parsed() {
    // A preprocessor directive followed by spaces is still a directive.
    let doc = Parser::default().parse(
        "ifdef::nope[]\nhidden\nendif::[]  \n\nThe rest of the document.\n\n== Section\n\nMore.",
    );
    assert!(
        doc.warnings().next().is_none(),
        "{:#?}",
        doc.warnings().collect::<Vec<_>>()
    );
    assert_eq!(
        rendered_paragraphs(&doc),
        vec!["The rest of the document.", "More."]
    );

    let doc = Parser::default().parse(":x:\n\nifdef::x[]  \nyes\nendif::[]\t");
    assert!(
        doc.warnings().next().is_none(),
        "{:#?}",
        doc.warnings().collect::<Vec<_>>()
    );
    assert_eq!(rendered_paragraphs(&doc), vec!["yes"]);

    // An opening table delimiter followed by a space still opens a table.
    let doc = Parser::default().parse("|=== \n|a\n|===");
    assert!(matches!(
        doc.child_blocks().next().unwrap(),
        crate::blocks::Block::Table(_)
    ));

    // A line holding only a tab is a blank line: it separates paragraphs ...
    let doc = Parser::default().parse("first\n\t\nsecond");
    assert_eq!(rendered_paragraphs(&doc), vec!["first", "second"]);

    // ... and ends the document header.
    let doc = Parser::default().parse("= T\n\t\npara");
    assert!(doc.header().author_line().is_none());
    assert!(doc.header().revision_line().is_none());
    assert_eq!(rendered_paragraphs(&doc), vec!["para"]);

    // An attribute entry's value does not keep a trailing tab, and a line
    // continuation followed by a tab is still a line continuation.
    let doc = Parser::default().parse(":name: value\t\n:multi: a \\\t\nb\n\n{name}|{multi}");
    assert_eq!(rendered_paragraphs(&doc), vec!["value|a b"]);

    // A section title, block title and block attribute line lose a trailing
    // tab.
    let doc = Parser::default()
        .parse(".Title\t\n[source,ruby]\t\n----\nx\n----\n\n== Section\t\n\nBody.");
    let listing = doc.child_blocks().next().unwrap();
    assert_eq!(listing.title(), Some("Title"));
    assert_eq!(listing.declared_style(), Some("source"));
    assert_eq!(first_section(&doc).section_title(), "Section");
}

#[test]
fn include_file_lines_are_normalized_only_for_asciidoc_files() {
    use crate::tests::fixtures::inline_file_handler::InlineFileHandler;

    // An include file with an AsciiDoc extension is normalized like the
    // primary document; any other file only loses its line endings.
    let handler = InlineFileHandler::from_pairs([("a.adoc", "x = 1  \n"), ("a.rb", "x = 1  \n")]);
    let doc = Parser::default()
        .with_safe_mode(SafeMode::Server)
        .with_include_file_handler(handler)
        .parse("----\ninclude::a.adoc[]\n----\n\n----\ninclude::a.rb[]\n----");

    let contents: Vec<&str> = doc
        .child_blocks()
        .map(|block| block.rendered_content().unwrap())
        .collect();
    assert_eq!(contents, vec!["x = 1", "x = 1  "]);
}

// Treating the following as non-normative because there is more detailed
// coverage of this topic in the includes module.

non_normative!(
    r#"
Normalization is only applied in certain cases to the lines of an include file.
Only include files that have a recognized AsciiDoc extension are normalized as described above.
For all other files, only the trailing end of line character is removed.
Include files can also have a different encoding, which is specified using the encoding attribute.
If the encoding attribute is not specified, UTF-8 is assumed.

When the AsciiDoc processor brings the lines back together to produce the rendered document (HTML, DocBook, etc), it joins the lines on the line feed character (`\n`).
"#
);
