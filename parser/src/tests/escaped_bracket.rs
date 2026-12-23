//! Tests for an escaped closing bracket (`\]`) inside the brackets of an inline
//! macro (issue #1807).
//!
//! Asciidoctor replaces `\]` with `]` in the whole bracketed text, and only
//! then parses that text as an attribute list. So the backslash is gone from
//! the link text and from every value, and the list the tree carries does not
//! have the same bytes as its source.
//!
//! Expected output was taken from Asciidoctor 2.0.26.

use pretty_assertions_sorted::assert_eq;

use crate::{
    Document, HasSpan, Parser,
    blocks::{Block, FindBlocks, IsBlock},
    inlines::InlineNode,
};

/// Asserts what each source renders to, in a document that defines the
/// attributes `t` (`b\`) and `u` (`v\]w`).
#[track_caller]
fn assert_rendered(cases: &[(&str, &str)]) {
    for (source, expected) in cases {
        let document = format!(":t: b\\\n:u: v\\]w\n\n{source}\n");
        let doc = Parser::default().parse(&document);

        let rendered = match doc.catalog().footnotes().first() {
            Some(footnote) => footnote.text.clone(),
            None => doc
                .child_blocks()
                .find_map(|block| block.rendered_content().map(str::to_string))
                .unwrap(),
        };

        assert_eq!(rendered, *expected, "{source:?}");
    }
}

#[test]
fn reaches_the_text_and_every_value_of_an_attribute_list() {
    // A `\]` in the text, in a named value, quoted or not, and in a
    // `mailto:` macro's subject and body.
    assert_rendered(&[
        (
            r"https://example.org[a\],role=r]",
            r#"<a href="https://example.org" class="r">a]</a>"#,
        ),
        (
            r"https://example.org[a,title=b\]]",
            r#"<a href="https://example.org" title="b]">a</a>"#,
        ),
        (
            r#"https://example.org[a\],title="b\], c",role='d\]']"#,
            r#"<a href="https://example.org" class="d]" title="b], c">a]</a>"#,
        ),
        (
            r#"https://example.org["a\], b^",role=r]"#,
            r#"<a href="https://example.org" class="r" target="_blank" rel="noopener">a], b</a>"#,
        ),
        (r"link:a[b\],role=r]", r#"<a href="a" class="r">b]</a>"#),
        (
            r#"link:a[x\y\],title="c\d\]"]"#,
            r#"<a href="a" title="c\d]">x\y]</a>"#,
        ),
        (r"link:a[b\\],role=r]", r#"<a href="a" class="r">b\]</a>"#),
        (r"link:a[b\]=c]", r#"<a href="a">b]=c</a>"#),
        (
            r"mailto:a@b.c[x\],Subj]",
            r#"<a href="mailto:a@b.c?subject=Subj">x]</a>"#,
        ),
        (
            r#"mailto:a@b.c[x\],"S\], t","B\]"]"#,
            r#"<a href="mailto:a@b.c?subject=S%5D%2C%20t&amp;body=B%5D">x]</a>"#,
        ),
        (
            r"xref:s[a\],role=r\]]",
            r##"<a href="#s" class="r]">a]</a>"##,
        ),
        (
            r"xref:o.adoc#f[a\],role=r]",
            r#"<a href="o.html#f" class="r">a]</a>"#,
        ),
        (
            r"image:a.png[b\],title=c\]]",
            r#"<span class="image"><img src="a.png" alt="b]" title="c]"></span>"#,
        ),
        (
            r#"image:a.png[title="b\], c",alt=d\],role=e\]]"#,
            r#"<span class="image e]"><img src="a.png" alt="d]" title="b], c"></span>"#,
        ),
        (
            r"image:a.png[b\\],20]",
            r#"<span class="image"><img src="a.png" alt="b\]" width="20"></span>"#,
        ),
        (
            r"icon:tip[alt=b\],title=c\]]",
            r#"<span class="icon">[b]&#93;</span>"#,
        ),
    ]);
}

#[test]
fn is_replaced_beside_a_line_break() {
    // The list is one line by the time it is parsed.
    assert_rendered(&[
        (
            "https://example.org[a\nb\\],title=\"c\nd\\]\"]",
            r#"<a href="https://example.org" title="c d]">a b]</a>"#,
        ),
        (
            "link:a[b\nc\\],role=r]",
            r#"<a href="a" class="r">b c]</a>"#,
        ),
        (
            "xref:s[a\nb\\],role=r]",
            r##"<a href="#s" class="r">a b]</a>"##,
        ),
        (
            "image:a.png[b\nc\\],title=\"d\ne\\]\"]",
            r#"<span class="image"><img src="a.png" alt="b c]" title="d e]"></span>"#,
        ),
    ]);
}

#[test]
fn a_line_break_inside_formatted_text_is_a_space_in_an_attribute_list() {
    // Asciidoctor joins the lines when the formatting is markup too, but a
    // passthrough is still a placeholder then and keeps its own.
    assert_rendered(&[
        (
            "image:a.png[*b\nc*,title=_d\ne_]",
            r#"<span class="image"><img src="a.png" alt="<strong>b c</strong>" title="<em>d e</em>"></span>"#,
        ),
        (
            "image:a.png[*+b\nc+ d\ne*]",
            "<span class=\"image\"><img src=\"a.png\" alt=\"<strong>b\nc d e</strong>\"></span>",
        ),
        (
            "link:a[*b\nc*,title=_d\ne_]",
            r#"<a href="a" title="<em>d e</em>"><strong>b c</strong></a>"#,
        ),
        (
            "xref:s[*b `c\nd`*,role=r]",
            r##"<a href="#s" class="r"><strong>b <code>c d</code></strong></a>"##,
        ),
        // Without a list, the text keeps its lines.
        ("link:a[*b\nc*]", "<a href=\"a\"><strong>b\nc</strong></a>"),
    ]);
}

#[test]
fn is_replaced_inside_formatted_text() {
    // Asciidoctor replaces `\]` once the formatting is markup, so it reaches
    // the formatted text as well.
    assert_rendered(&[
        (
            r"link:a[*b\]c*,role=r]",
            r#"<a href="a" class="r"><strong>b]c</strong></a>"#,
        ),
        (
            r"link:a[*b _c\]_ d*,title=`e\]`]",
            r#"<a href="a" title="<code>e]</code>"><strong>b <em>c]</em> d</strong></a>"#,
        ),
        (
            r"xref:s[_b\]_ c\],role=r]",
            r##"<a href="#s" class="r"><em>b]</em> c]</a>"##,
        ),
        (
            r"image:a.png[b\] *c\]*]",
            r#"<span class="image"><img src="a.png" alt="b] <strong>c]</strong>"></span>"#,
        ),
    ]);
}

#[test]
fn is_replaced_beside_special_characters() {
    // A character or entity reference makes the text differ from the source
    // in more than the backslash.
    assert_rendered(&[(
        r"link:a[b\] &copy; < c\],title=d & e\]]",
        r#"<a href="a" title="d &amp; e]">b] &copy; &lt; c]</a>"#,
    )]);
}

#[test]
fn stays_in_a_passthrough() {
    // Asciidoctor holds a placeholder for a passthrough when it replaces the
    // `\]` pairs. A `pass:[]` or `stem:[]` macro does its own replacement.
    assert_rendered(&[
        (
            r"link:a[+b\]+ c\],title=+d\]+]",
            r#"<a href="a" title="d\]">b\] c]</a>"#,
        ),
        (
            r"link:a[[k]+b\]+ [.m]#c\]#,role=r]",
            r#"<a href="a" class="r"><span class="k">b\]</span> <span class="m">c]</span></a>"#,
        ),
        (
            r"xref:s[pass:[b\]] c\],role=r]",
            r##"<a href="#s" class="r">b] c]</a>"##,
        ),
        (
            r"image:a.png[+b\]+ c\],title=+d\]+]",
            r#"<span class="image"><img src="a.png" alt="b\] c]" title="d\]"></span>"#,
        ),
        (
            r"link:a[stem:[x\]] c\],role=r]",
            r#"<a href="a" class="r">\$x]\$ c]</a>"#,
        ),
    ]);
}

#[test]
fn is_replaced_where_an_attribute_value_supplies_the_backslash() {
    // `{t}` is `b\` and `{u}` is `v\]w`: the pair can come from a value, or be
    // half in one.
    assert_rendered(&[
        (
            r"link:a[{t}] {u},title={t}]]",
            r#"<a href="a" title="b]">b] v]w</a>"#,
        ),
        (
            r"link:a[*{t}] {u}*,role=r]",
            r#"<a href="a" class="r"><strong>b] v]w</strong></a>"#,
        ),
    ]);
}

#[test]
fn is_replaced_inside_formatted_text_without_an_attribute_list() {
    // The same replacement, in a text that is not parsed as a list.
    assert_rendered(&[
        (
            r"link:a[*((b\]c)) <<s,d\]e>>*]",
            r##"<a href="a"><strong>b]c <a href="#s">d]e</a></strong></a>"##,
        ),
        (
            r"https://example.org[*a\]b*]",
            r#"<a href="https://example.org"><strong>a]b</strong></a>"#,
        ),
        (r"link:a[_b\]_]", r#"<a href="a"><em>b]</em></a>"#),
        (r"xref:s[`b\]`]", r##"<a href="#s"><code>b]</code></a>"##),
        (r"footnote:[*b\]* c\]]", r"<strong>b]</strong> c]"),
    ]);
}

#[test]
fn stays_where_no_bracket_delimits_the_text() {
    assert_rendered(&[
        // The text of a shorthand cross reference has no brackets.
        (r"<<s,*b\]*>>", r##"<a href="#s"><strong>b\]</strong></a>"##),
        // The attribute list of a block macro is parsed as written.
        (
            "xref:s[a]\n\nimage::a.png[b\\],title=c\\]]",
            r##"<a href="#s">a</a>"##,
        ),
    ]);

    let doc = Parser::default().parse("image::a.png[b\\],title=c\\]]");
    let Some(Block::Media(media)) = doc.child_blocks().next() else {
        panic!("expected a block image");
    };

    assert_eq!(media.alt(), Some("b\\]"));
    assert_eq!(media.title(), Some("c\\]"));
}

/// Returns the inline nodes of the paragraph that starts `doc`.
fn inlines<'a>(doc: &'a Document) -> &'a [InlineNode<'a>] {
    match doc.child_blocks().next() {
        Some(Block::Simple(paragraph)) => paragraph.content().inlines(),
        other => panic!("expected a paragraph, got {other:?}"),
    }
}

#[test]
fn the_nodes_keep_the_location_of_what_was_written() {
    // The values have no backslash, and the locations cover the source with
    // it, on the right line and column.
    let source = "x\ny link:a[b\\],title=c\\]] z";

    let doc = Parser::default().parse(source);
    let nodes = inlines(&doc);
    let [
        _,
        InlineNode::Ref(link),
        InlineNode::Text { location: z, .. },
    ] = nodes
    else {
        panic!("expected a link between two texts, got {nodes:?}");
    };

    assert_eq!(link.location.data(), "link:a[b\\],title=c\\]]");
    assert_eq!((link.location.line(), link.location.col()), (2, 3));

    assert_eq!(link.attrs.span().data(), "b\\],title=c\\]");
    assert_eq!((link.attrs.span().line(), link.attrs.span().col()), (2, 10));
    assert_eq!(link.attrs.nth_attribute(1).unwrap().value(), "b]");
    assert_eq!(link.attrs.named_attribute("title").unwrap().value(), "c]");

    let [InlineNode::Text { value, location }] = link.children.as_slice() else {
        panic!("expected one text, got {:?}", link.children);
    };

    assert_eq!(value.as_ref(), "b]");
    assert_eq!(location, &link.attrs.span());

    assert_eq!(z.data(), " z");
    assert_eq!((z.line(), z.col()), (2, 24));
}

#[test]
fn an_image_keeps_the_location_of_its_brackets() {
    let source = "y image:a.png[b\\],title=c\nd\\]] z";

    let doc = Parser::default().parse(source);
    let nodes = inlines(&doc);
    let [
        _,
        InlineNode::Image(image),
        InlineNode::Text { location: z, .. },
    ] = nodes
    else {
        panic!("expected an image between two texts, got {nodes:?}");
    };

    assert_eq!(image.alt.as_deref(), Some("b]"));
    assert_eq!(
        image.attrs.named_attribute("title").unwrap().value(),
        "c d]"
    );
    assert_eq!(image.attrs.span().data(), "b\\],title=c\nd\\]");
    assert_eq!(
        (image.attrs.span().line(), image.attrs.span().col()),
        (1, 15)
    );
    assert_eq!((z.line(), z.col()), (2, 5));
}

#[test]
fn formatted_text_keeps_its_location() {
    let doc = Parser::default().parse("link:a[*b\\]c*,role=r]");
    let nodes = inlines(&doc);
    let [InlineNode::Ref(link)] = nodes else {
        panic!("expected a link, got {nodes:?}");
    };

    let [InlineNode::Styled(strong)] = link.children.as_slice() else {
        panic!("expected one span, got {:?}", link.children);
    };

    assert_eq!(strong.location.data(), "*b\\]c*");

    let [InlineNode::Text { value, location }] = strong.children.as_slice() else {
        panic!("expected one text, got {:?}", strong.children);
    };

    assert_eq!(value.as_ref(), "b]c");
    assert_eq!(location.data(), "b\\]c");
}

#[test]
fn a_cross_reference_role_holds_the_source_of_its_formatting_without_the_backslash() {
    // Asciidoctor writes the `<strong>` markup into the class. The crate writes
    // what the author typed, less the backslash that belongs to the macro.
    assert_rendered(&[(
        "xref:s[a,role=*h\\]l*]",
        r##"<a href="#s" class="*h]l*">a</a>"##,
    )]);
}
