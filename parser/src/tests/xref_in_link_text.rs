//! Tests for a cross-reference in the text of a link (issue #1808).
//!
//! The reference shows the text it would have elsewhere, with no link of its
//! own, since HTML does not allow a link in a link. Asciidoctor nests the two.
//! Apart from the missing inner link, and where a test says otherwise, expected
//! output was taken from Asciidoctor 2.0.26.

use pretty_assertions_sorted::assert_eq;

use crate::{
    Document, HasSpan, Parser,
    blocks::{Block, FindBlocks, IsBlock},
    inlines::{InlineNode, Ref, RefVariant},
    parser::{InlineRenderer, RenderContext, XrefRenderParams},
    warnings::WarningKind,
};

/// What the references in these tests point to. It stands below them, so each
/// one is a forward reference.
const TARGETS: &str = "\n\n[#s1]\n== One\n\n[#fmt]\n== A *bold* `c` & d\n";

fn first_block<'a>(doc: &'a Document) -> &'a Block<'a> {
    doc.child_blocks().next().unwrap()
}

/// Asserts what each source renders to as a paragraph, both above and below
/// the targets.
#[track_caller]
fn assert_rendered(cases: &[(&str, &str)]) {
    for (source, expected) in cases {
        let doc = Parser::default().parse(&format!("{source}{TARGETS}"));

        assert_eq!(
            first_block(&doc).rendered_content().unwrap(),
            *expected,
            "{source:?}"
        );

        let doc = Parser::default().parse(&format!("{TARGETS}\n{source}\n"));
        let paragraph = doc.descendant_blocks().last().unwrap();

        assert_eq!(
            paragraph.rendered_content().unwrap(),
            *expected,
            "{source:?} below its targets"
        );
    }
}

/// The first reference in `doc`, which is the outer link.
fn outer_link<'a>(doc: &'a Document) -> &'a Ref<'a> {
    first_block(doc)
        .content()
        .unwrap()
        .inlines()
        .iter()
        .find_map(as_ref)
        .unwrap()
}

fn as_ref<'a>(node: &'a InlineNode<'a>) -> Option<&'a Ref<'a>> {
    match node {
        InlineNode::Ref(reference) => Some(reference),
        _ => None,
    }
}

#[test]
fn shows_the_text_of_the_reference_in_every_link_macro() {
    for (open, href) in [
        ("https://example.org", "https://example.org"),
        ("link:https://example.org", "https://example.org"),
        ("link:a.html", "a.html"),
        ("mailto:a@b.c", "mailto:a@b.c"),
    ] {
        for (reference, text) in [
            ("<<s1>>", "One"),
            ("<<s1,the one>>", "the one"),
            ("<<s1,the *one*>>", "the <strong>one</strong>"),
            (r"xref:s1[the one\]", "the one"),
            (r"xref:s1[\]", "One"),
            (r"*<<s1>>*", "<strong>One</strong>"),
            ("<<fmt>>", "A <strong>bold</strong> <code>c</code> &amp; d"),
            ("<<One>>", "One"),
            ("<<nope>>", "[nope]"),
            ("<<other.adoc#x>>", "other.html"),
        ] {
            // A comma in a `mailto:` text starts the subject.
            if href.starts_with("mailto") && reference.contains(',') {
                continue;
            }

            assert_rendered(&[(
                &format!("a {open}[see {reference} now] b"),
                &format!(r#"a <a href="{href}">see {text} now</a> b"#),
            )]);
        }
    }
}

#[test]
fn an_attribute_list_belongs_to_the_link() {
    assert_rendered(&[
        (
            "https://example.org[see <<s1>>,role=r]",
            r#"<a href="https://example.org" class="r">see One</a>"#,
        ),
        (
            "link:a[see <<s1>> & *<<s1>>*,window=_blank]",
            r#"<a href="a" target="_blank" rel="noopener">see One &amp; <strong>One</strong></a>"#,
        ),
        (
            r#"link:a["see <<s1,the one>>",role=r]"#,
            r#"<a href="a" class="r">see the one</a>"#,
        ),
        (
            r#"link:a["see <<s1,the *b* one>>",role=r]"#,
            r#"<a href="a" class="r">see the <strong>b</strong> one</a>"#,
        ),
        (
            "mailto:a@b.c[see <<s1>>,Hi]",
            r#"<a href="mailto:a@b.c?subject=Hi">see One</a>"#,
        ),
        (
            "https://example.org[see <<s1>>^]",
            r#"<a href="https://example.org" target="_blank" rel="noopener">see One</a>"#,
        ),
        // The comma of the shorthand ends the text here.
        (
            "link:a[see <<s1,the one>>,role=r]",
            r#"<a href="a" class="r">see &lt;&lt;s1</a>"#,
        ),
    ]);
}

#[test]
fn the_link_runs_to_the_end_of_the_reference() {
    // The first `]` ends the link, and the reference goes on to the next one.
    assert_rendered(&[
        (
            "a https://example.org[see xref:s1[the one] now] b",
            r#"a <a href="https://example.org">see the one now</a> b"#,
        ),
        (
            "link:a[xref:s1[*x* & y] _z_] b ]",
            r#"<a href="a"><strong>x</strong> &amp; y <em>z</em></a> b ]"#,
        ),
        // The attribute list is the reference's own.
        (
            "link:a[see xref:s1[the one],role=r] b",
            r#"<a href="a">see the one</a> b"#,
        ),
        (
            "link:a[x xref:s1[A]] and link:b[y xref:s1[B]]",
            r#"<a href="a">x A</a> and <a href="b">y B</a>"#,
        ),
        // A shorthand whose text holds a bracket.
        ("link:a[see <<s1,x]y>> z", r#"<a href="a">see xy</a> z"#),
        // The reference takes in another one, which it does not show as such.
        (
            "link:a[see xref:s1[x] <<s1>>] y",
            r#"<a href="a">see x &lt;&lt;s1&gt;&gt;</a> y"#,
        ),
        // An escaped reference stays as written, in the link and behind it.
        (
            r"link:a[see \xref:s1[x] y] z",
            r#"<a href="a">see xref:s1[x</a> y] z"#,
        ),
        // Nothing closes the reference.
        (
            "link:a[see xref:s1[x] y",
            r#"<a href="a">see xref:s1[x</a> y"#,
        ),
    ]);
}

#[test]
fn an_empty_macro_shows_the_text_of_its_target() {
    // Asciidoctor finds the link's `</a>` between the brackets, takes it for
    // the reference's text, and shows `see `.
    assert_rendered(&[
        (
            "https://example.org[see xref:s1[]]",
            r#"<a href="https://example.org">see One</a>"#,
        ),
        (
            "link:a[see xref:nope[] now]",
            r#"<a href="a">see [nope] now</a>"#,
        ),
    ]);
}

#[test]
fn a_reference_that_has_no_well_formed_reading_stays_as_written() {
    assert_rendered(&[
        // It would put the second link into the first.
        (
            "link:a[x xref:s1[y] link:b[z] w]",
            r#"<a href="a">x xref:s1[y</a> <a href="b">z</a> w]"#,
        ),
        (
            "link:a[x xref:s1[y] *link:b[z]* w]",
            r#"<a href="a">x xref:s1[y</a> <strong><a href="b">z</a></strong> w]"#,
        ),
        (
            "link:a[x xref:s1[y] ((*link:b[z]*)) w]",
            r#"<a href="a">x xref:s1[y</a> <strong><a href="b">z</a></strong> w]"#,
        ),
        // It starts inside the formatted text and ends outside it.
        (
            "link:a[*xref:s1[x*] y]",
            r#"<a href="a"><strong>xref:s1[x</strong></a> y]"#,
        ),
        // Its target holds formatted text.
        (
            "link:a[x <<s**1**,b]c>> w",
            r#"<a href="a">x &lt;&lt;s<strong>1</strong>,b</a>c&gt;&gt; w"#,
        ),
        (
            "link:a[x xref:s((1))[y] w]",
            r#"<a href="a">x xref:s1[y</a> w]"#,
        ),
        // Its target is a script.
        (
            "link:a[x xref:javascript:alert(1)//#x[y] w]",
            r#"<a href="a">x xref:javascript:alert(1)//#x[y</a> w]"#,
        ),
        // It ends in the middle of the next reference.
        (
            "link:a[x xref:s1[y] <<s1,b]c>>",
            r##"<a href="a">x xref:s1[y</a> <a href="#s1">b]c</a>"##,
        ),
    ]);
}

#[test]
fn a_reference_in_a_passthrough_stays_as_written() {
    assert_rendered(&[(
        "link:a[`+<<s1>>+` <<s1>>] pass:q[*<<s1>>*]",
        r#"<a href="a"><code>&lt;&lt;s1&gt;&gt;</code> One</a> <strong><<s1>></strong>"#,
    )]);
}

#[test]
fn a_passthrough_that_substitutes_its_own_body_is_searched_once() {
    assert_rendered(&[(
        "[x-]++a <<s1>>++ <<s1>>",
        r##"<code>a <a href="#s1">One</a></code> <a href="#s1">One</a>"##,
    )]);
}

#[test]
fn a_reference_in_the_text_of_a_reference_is_not_searched_for() {
    assert_rendered(&[
        (
            "xref:s1[a <<s1>> b]",
            r##"<a href="#s1">a &lt;&lt;s1&gt;&gt; b</a>"##,
        ),
        // A bare link's text is its target.
        (
            "https://example.org/xref:s1[] <<s1>>",
            r##"<a href="https://example.org/xref:s1" class="bare">https://example.org/xref:s1</a> <a href="#s1">One</a>"##,
        ),
    ]);
}

#[test]
fn an_escaped_reference_loses_its_backslash() {
    assert_rendered(&[(
        r"link:a[see \<<s1>> now]",
        r#"<a href="a">see &lt;&lt;s1&gt;&gt; now</a>"#,
    )]);
}

#[test]
fn xrefstyle_applies() {
    let doc = Parser::default().parse(
        ":sectnums:\n:xrefstyle: full\n\nlink:a[see <<s1>>] link:a[xref:s1[xrefstyle=short\\]]\n\n[#s1]\n== One\n",
    );

    assert_eq!(
        first_block(&doc).rendered_content().unwrap(),
        r#"<a href="a">see Section 1, &#8220;One&#8221;</a> <a href="a">Section 1</a>"#
    );
}

#[test]
fn works_without_the_special_characters_step() {
    let doc = Parser::default().parse(&format!(
        "[subs=macros]\nlink:a[see xref:s1[the one\\],role=r]{TARGETS}"
    ));

    assert_eq!(
        first_block(&doc).rendered_content().unwrap(),
        r#"<a href="a" class="r">see the one</a>"#
    );
}

#[test]
fn works_wherever_the_link_stands() {
    let link = "https://example.org[see <<s1>>]";
    let expected = r#"<a href="https://example.org">see One</a>"#;

    // A list item, a table cell, a block title and a section title.
    for source in [
        format!("* {link}"),
        format!("|===\n|{link}\n|==="),
        format!(".{link}\n====\nx\n===="),
        format!("== {link}\n\nx"),
    ] {
        let doc = Parser::default().parse(&format!("{source}{TARGETS}"));

        let found = match first_block(&doc) {
            Block::List(list) => list
                .child_blocks()
                .next()
                .and_then(|item| item.child_blocks().next())
                .and_then(|text| text.rendered_content())
                .map(str::to_string),

            Block::Table(table) => Some(format!("{:?}", table.body_rows())),
            Block::Section(section) => Some(section.section_title().to_string()),
            block => block.title().map(str::to_string),
        };

        let found = found.unwrap().replace("\\\"", "\"");
        assert!(found.contains(expected), "{source:?}: {found}");
    }

    let doc = Parser::default().parse(&format!("a footnote:[see {link}\\]]{TARGETS}"));
    let footnotes = doc.catalog().footnotes();
    assert_eq!(footnotes.first().unwrap().text, format!("see {expected}]"));
}

#[test]
fn a_reference_to_a_title_that_holds_the_link_shows_its_text() {
    let doc = Parser::default().parse(
        "[#s1]\n== One\n\n[#t]\n== https://example.org[see <<s1>>]\n\n[#b]\n.link:a[b <<s1>>]\n====\nx\n====\n\nSee <<t>> and <<b>>.\n",
    );

    assert_eq!(
        doc.descendant_blocks()
            .last()
            .unwrap()
            .rendered_content()
            .unwrap(),
        r##"See <a href="#t">see One</a> and <a href="#b">b One</a>."##
    );
}

#[test]
fn a_missing_target_is_reported_once() {
    for source in [
        "link:a[see <<nope>>]",
        "link:a[see <<nope>>,role=r]",
        "link:a[see xref:nope[x] now]",
    ] {
        let doc = Parser::default().parse(source);

        let targets: Vec<String> = doc
            .warnings()
            .filter_map(|warning| match &warning.kind {
                WarningKind::PossibleInvalidReference { target } => Some(target.clone()),
                _ => None,
            })
            .collect();

        assert_eq!(targets, ["nope"], "{source:?}");
    }
}

#[test]
fn the_tree_holds_the_reference_below_the_link() {
    let doc = Parser::default().parse("a link:x[see <<s1>> now] b\n\n[#s1]\n== One\n");
    let link = outer_link(&doc);
    assert_eq!(link.variant, RefVariant::Link);
    assert_eq!(link.span().data(), "link:x[see <<s1>> now]");

    let xref = link.children.iter().find_map(as_ref).unwrap();
    assert_eq!(xref.variant, RefVariant::Xref);
    assert_eq!(xref.target.as_ref(), "s1");
    assert_eq!(xref.span().data(), "<<s1>>");
    assert_eq!(xref.resolved.as_ref().unwrap().href, "#s1");
}

#[test]
fn the_tree_extends_the_link_over_a_reference_that_ends_behind_it() {
    let doc = Parser::default().parse("a link:x[see xref:s1[One] now] b\n");
    let link = outer_link(&doc);
    assert_eq!(link.span().data(), "link:x[see xref:s1[One] now]");
    assert_eq!(link.children.len(), 3);

    let xref = link.children.iter().find_map(as_ref).unwrap();
    assert_eq!(xref.span().data(), "xref:s1[One");

    assert!(matches!(
        xref.children.as_slice(),
        [InlineNode::Text { value, .. }] if value.as_ref() == "One"
    ));

    let inlines = first_block(&doc).content().unwrap().inlines();

    assert!(matches!(
        inlines.last(),
        Some(InlineNode::Text { value, .. }) if value.as_ref() == " b"
    ));
}

/// A renderer from before `render_xref_in_link`: it overrides `render_xref`
/// alone.
#[derive(Debug)]
struct OldRenderer;

impl InlineRenderer for OldRenderer {
    fn render_xref(&self, params: &XrefRenderParams, _: &RenderContext, dest: &mut String) {
        dest.push_str(&format!("<x-ref to={}/>", params.target));
    }
}

/// A renderer that overrides both methods.
#[derive(Debug)]
struct NewRenderer;

impl InlineRenderer for NewRenderer {
    fn render_xref(&self, params: &XrefRenderParams, _: &RenderContext, dest: &mut String) {
        dest.push_str(&format!("<x-ref to={}/>", params.target));
    }

    fn render_xref_in_link(&self, params: &XrefRenderParams, _: &RenderContext, dest: &mut String) {
        dest.push_str(&format!("{{{}}}", params.target));
    }
}

#[test]
fn a_custom_renderer_writes_no_nested_link() {
    let source =
        "<<s1>> link:a[see *<<s1>>*] footnote:[<<s1>> link:a[see <<s1>>]]\n\n[#s1]\n== One\n";

    let render = |mut parser: Parser| {
        let doc = parser.parse(source);
        let text = first_block(&doc).rendered_content().unwrap().to_string();
        let text = text.split(" <sup").next().unwrap().to_string();
        (
            text,
            doc.catalog().footnotes().first().unwrap().text.clone(),
        )
    };

    let (text, footnote) = render(Parser::default().with_inline_renderer(OldRenderer));

    assert_eq!(
        text,
        r#"<x-ref to=s1/> <a href="a">see <strong>One</strong></a>"#
    );

    assert_eq!(footnote, r#"<x-ref to=s1/> <a href="a">see One</a>"#);

    let (text, footnote) = render(Parser::default().with_inline_renderer(NewRenderer));

    assert_eq!(
        text,
        r#"<x-ref to=s1/> <a href="a">see <strong>{s1}</strong></a>"#
    );

    assert_eq!(footnote, r#"<x-ref to=s1/> <a href="a">see {s1}</a>"#);
}

#[test]
fn a_line_break_in_the_text_of_the_reference_is_kept() {
    // The line break is a node by the time the macros step runs.
    let doc = Parser::default()
        .parse("[subs=\"post_replacements,macros\"]\nlink:a[see xref:s1[x +\ny] z] w\n");

    assert_eq!(
        first_block(&doc).rendered_content().unwrap(),
        "<a href=\"a\">see x<br>\ny z</a> w"
    );
}
