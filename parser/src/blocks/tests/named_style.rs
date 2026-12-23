//! A named `style=` attribute. Unless a test says otherwise, every expected
//! value is what Asciidoctor 2.0.26 gives for the same source, except that this
//! crate reports no style where Asciidoctor supplies a default one (`example`
//! for `====`, `arabic` for an ordered list, and so on).

use pretty_assertions_sorted::assert_eq;

use crate::{
    blocks::{BlockSelector, FindBlocks, IsBlock},
    tests::prelude::*,
};

/// Checks the resolved context and style of the first block in `source`.
#[track_caller]
fn check(source: &str, context: &str, style: Option<&str>) {
    let doc = Parser::default().parse(source);
    let block = doc.child_blocks().next().unwrap();

    assert_eq!(block.resolved_context().as_ref(), context, "{source}");
    assert_eq!(block.resolved_style(), style, "{source}");
}

/// Checks the first item's text and the last paragraph's text in `source`.
#[track_caller]
fn check_entry_and_reference(source: &str, entry: &str, reference: &str) {
    let doc = Parser::default().parse(source);

    let rendered: Vec<&str> = doc
        .descendant_blocks()
        .filter_map(|block| block.rendered_content())
        .collect();

    assert_eq!(rendered, [entry, reference], "{source}");
}

#[test]
fn does_not_select_how_a_paragraph_is_parsed() {
    for style in [
        "quote", "verse", "source", "listing", "literal", "NOTE", "abstract", "comment", "stem",
        "normal", "x",
    ] {
        check(&format!("[style={style}]\npara"), "paragraph", Some(style));
    }

    // `[normal]` would turn this into a paragraph; `[style=normal]` does not.
    let doc = Parser::default().parse("[style=normal]\n indented");
    let block = doc.child_blocks().next().unwrap();
    assert_eq!(block.resolved_style(), Some("normal"));

    let crate::blocks::Block::Simple(simple) = block else {
        panic!("expected a simple block");
    };
    assert_eq!(simple.style(), crate::blocks::SimpleBlockStyle::Literal);
}

#[test]
fn is_not_the_declared_style() {
    let doc = Parser::default().parse("[style=x]\npara");
    let block = doc.child_blocks().next().unwrap();

    assert_eq!(block.declared_style(), None);
    assert_eq!(doc.warnings().count(), 0);
}

#[test]
fn selector_matches_it() {
    let doc = Parser::default().parse("[style=x]\npara\n\npara");

    assert_eq!(doc.find_blocks(&BlockSelector::new().style("x")).count(), 1);
}

#[test]
fn does_not_change_a_section() {
    for style in ["appendix", "discrete", "bibliography"] {
        check(&format!("[style={style}]\n== Sec"), "section", None);
    }

    // The section's list does not inherit a named style.
    let doc = Parser::default().parse("[style=bibliography]\n== Sec\n\n* a");
    assert!(
        doc.descendant_blocks()
            .all(|block| block.resolved_style().is_none())
    );
}

#[test]
fn is_overwritten_on_blocks_with_a_style_of_their_own() {
    for (source, context) in [
        ("----\na\n----", "listing"),
        ("====\na\n====", "example"),
        ("____\na\n____", "quote"),
        ("--\na\n--", "open"),
        ("|===\n|a\n|===", "table"),
        ("++++\na\n++++", "pass"),
        ("> md", "quote"),
        (". a", "list"),
        ("<1> a", "list"),
    ] {
        check(&format!("[style=NOTE]\n{source}"), context, None);
    }

    check("[style=x]\nNOTE: para", "admonition", Some("NOTE"));
    check("[style=x]\n```ruby\na\n```", "listing", Some("source"));
}

#[test]
fn is_dropped_from_a_media_macro() {
    check("[style=x]\nimage::a.png[]", "image", None);
    check("image::a.png[style=x]", "image", None);
    check("[style=x]\nvideo::a.mp4[style=y]", "video", None);
}

#[test]
fn on_lists_and_breaks() {
    check("[style=square]\n* a", "list", Some("square"));
    check("[style=horizontal]\na:: b", "list", Some("horizontal"));
    check("[style=qanda]\na:: b", "list", Some("qanda"));
    check("[style=x]\n'''", "thematic_break", Some("x"));
    check("[style=x]\n<<<", "page_break", Some("x"));
}

#[test]
fn on_a_toc_macro() {
    check("[style=x]\ntoc::[]", "toc", Some("x"));
    check("toc::[style=x]", "toc", Some("x"));
    check("[q]\ntoc::[]", "toc", Some("q"));

    // One in the brackets wins over any above, even a positional one.
    check("[q]\ntoc::[style=x]", "toc", Some("x"));
    check("[style=q]\ntoc::[style=x]", "toc", Some("x"));
    check("[q]\ntoc::[style=]", "toc", Some(""));
    check("[q]\ntoc::[style=None]", "toc", Some("q"));
}

#[test]
fn positional_style_wins() {
    check("[quote,style=x]\npara", "quote", Some("quote"));
    check("[\"quote\",style=x]\npara", "quote", Some("quote"));
    check("[unknown,style=x]\npara", "paragraph", Some("unknown"));
    check("[square,style=x]\n* a", "list", Some("square"));

    // In any other position it is not a style.
    check("[style=x,quote]\npara", "paragraph", Some("x"));
}

#[test]
fn shorthand_without_a_style_leaves_it() {
    check("[.r,style=x]\npara", "paragraph", Some("x"));
    check("[#i%o,style=x]\npara", "paragraph", Some("x"));
    check("[,style=x]\npara", "paragraph", Some("x"));

    // Merging the roles leaves the first positional attribute empty.
    check("[.r,style=x]\n[role=s]\npara", "paragraph", Some("x"));
}

#[test]
fn first_positional_that_is_no_shorthand_displaces_it() {
    // Asciidoctor's style here is the positional value itself (`a b` and an
    // empty one); this crate does not take either as a style.
    check("[a b,style=x]\npara", "paragraph", None);
    check("[\"\",style=x]\npara", "paragraph", None);
}

#[test]
fn values() {
    check("[style=\"a b\"]\npara", "paragraph", Some("a b"));
    check("[style=]\npara", "paragraph", Some(""));
    check("[style=None]\npara", "paragraph", None);
    check(":s: x\n\n[style={s}]\npara", "paragraph", Some("x"));
}

#[test]
fn repeated_and_quoted_none() {
    for block in ["para", "* a"] {
        let context = if block == "para" { "paragraph" } else { "list" };

        for (list, style) in [
            ("[style=x,style=y]", Some("y")),
            ("[style=x,style=]", Some("")),
            ("[style=x,style=None]", Some("x")),
            ("[style=x,style=\"None\"]", Some("None")),
            ("[style='None']", Some("None")),
            ("[style=x]\n[style=y,style=z]", Some("z")),
            ("[style=x,style=y]\n[style=z]", Some("z")),
            ("[style=x,style=y]\n[.r]", Some("y")),
        ] {
            check(&format!("{list}\n{block}"), context, style);
        }
    }
}

#[test]
fn across_attribute_lines() {
    check("[style=x]\n[style=y]\npara", "paragraph", Some("y"));
    check("[style=x]\n[style=]\npara", "paragraph", Some(""));
    check("[style=x]\n[style=None]\npara", "paragraph", Some("x"));
    check("[.r,style=x]\n[.s]\npara", "paragraph", Some("x"));
    check("[style=x]\n.T\n[[i]]\npara", "paragraph", Some("x"));
}

#[test]
fn positional_style_wins_across_lines() {
    check("[style=x]\n[quote]\npara", "quote", Some("quote"));
    check("[quote]\n[style=x]\npara", "quote", Some("quote"));
    check("[quote]\n[.r,style=x]\n[a=b]\npara", "quote", Some("quote"));

    // Deliberate difference: Asciidoctor's style is `x` in these two, since it
    // applies the positional style again only when a line has no first
    // positional attribute. It parses the first as a quote all the same.
    check("[quote]\n[.r,style=x]\npara", "quote", Some("quote"));
    check("[square]\n[.r,style=x]\n* a", "list", Some("square"));
}

#[test]
fn named_bibliography_style() {
    check_entry_and_reference(
        "[style=bibliography]\n* [[[a]]] b\n\n<<a>>",
        "<a id=\"a\"></a>[a] b",
        "<a href=\"#a\">[a]</a>",
    );

    // An ordered list does not keep the style.
    check_entry_and_reference(
        "[style=bibliography]\n. [[[a]]] b\n\n<<a>>",
        "[<a id=\"a\"></a>] b",
        "<a href=\"#a\">[a]</a>",
    );

    // Deliberate difference: Asciidoctor shows `[a]` in the reference, though
    // it shows `[L]` in the entry.
    check_entry_and_reference(
        "[style=bibliography]\n* [[[a,L]]] b\n\n<<a>>",
        "<a id=\"a\"></a>[L] b",
        "<a href=\"#a\">[L]</a>",
    );
}

#[test]
fn bibliography_section_overrides_it() {
    let doc = Parser::default().parse("[bibliography]\n== Sec\n\n[style=square]\n* a");
    let section = doc.child_blocks().next().unwrap();
    let list = section.child_blocks().next().unwrap();

    assert_eq!(list.resolved_style(), Some("bibliography"));
}
