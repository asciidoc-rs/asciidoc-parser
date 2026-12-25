//! Tests for the public [`InlineRenderer`] extension surface: a
//! downstream renderer that overrides only the substitutions it cares about and
//! inherits the built-in HTML behavior (including `data-uri` embedding) for the
//! rest, plus the [`Parser`] accessors that expose the registered file
//! handlers.
//!
//! [`InlineRenderer`]: crate::parser::InlineRenderer

use crate::{
    Span,
    content::{Content, SubstitutionStep},
    inlines::Image,
    parser::{ImageContext, InlineRenderer, RenderContext, SpecialCharacter, SvgContext},
    tests::{
        fixtures::{
            image_file_handler::ImageFileHandlerFixture, svg_file_handler::SvgFileHandlerFixture,
        },
        prelude::*,
    },
};

/// The bytes the image file handler returns for `circle.svg`, and the strict
/// base64 of those bytes (the `data:` URI payload). Shared with the ported
/// Asciidoctor substitution tests.
const CIRCLE_SVG: &str = concat!(
    "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n",
    "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"500\" height=\"500\" ",
    "style=\"fill:red\" viewBox=\"0 0 500 500\">",
    "<circle cx=\"250\" cy=\"250\" r=\"200\"/></svg>",
);

const CIRCLE_SVG_BASE64: &str = concat!(
    "PD94bWwgdmVyc2lvbj0iMS4wIiBlbmNvZGluZz0iVVRGLTgiPz4KPHN2ZyB4bWxucz0iaHR0",
    "cDovL3d3dy53My5vcmcvMjAwMC9zdmciIHdpZHRoPSI1MDAiIGhlaWdodD0iNTAwIiBzdHls",
    "ZT0iZmlsbDpyZWQiIHZpZXdCb3g9IjAgMCA1MDAgNTAwIj48Y2lyY2xlIGN4PSIyNTAiIGN5",
    "PSIyNTAiIHI9IjIwMCIvPjwvc3ZnPg==",
);

fn rendered(doc: &crate::Document) -> String {
    rendered_paragraphs(doc).join("\n")
}

/// A renderer that overrides only [`render_special_character`], emitting
/// bracketed placeholders instead of HTML entities. Every other substitution
/// falls through to the inherited default (the built-in HTML renderer).
///
/// [`render_special_character`]: InlineRenderer::render_special_character
#[derive(Debug)]
struct BracketSpecialChars;

impl InlineRenderer for BracketSpecialChars {
    fn render_special_character(
        &self,
        type_: SpecialCharacter,
        _context: &RenderContext,
        dest: &mut String,
    ) {
        match type_ {
            SpecialCharacter::Lt => dest.push_str("[LT]"),
            SpecialCharacter::Gt => dest.push_str("[GT]"),
            SpecialCharacter::Ampersand => dest.push_str("[AMP]"),
        }
    }
}

#[test]
fn overrides_one_method_and_inherits_the_rest() {
    // Only special-character rendering is customized; the `*strong*` quote
    // substitution is inherited unchanged from the built-in HTML renderer,
    // proving a consumer no longer faces an all-or-nothing implementation.
    let doc = Parser::default()
        .with_inline_renderer(BracketSpecialChars)
        .parse("a < b > c & d *bold*");

    assert_eq!(
        rendered(&doc),
        "a [LT] b [GT] c [AMP] d <strong>bold</strong>"
    );
}

#[test]
fn rendered_accessors_return_the_configured_renderers_output() {
    // `Content::rendered`, `IsBlock::rendered_content`, `IsBlock::title`,
    // `SectionBlock::section_title` and `Document::doctitle` are
    // format-neutral: each returns whatever the parser's configured inline
    // renderer produced, which is not HTML under a custom renderer.
    let doc = Parser::default()
        .with_inline_renderer(BracketSpecialChars)
        .parse("= Doc <\n\n== Sec >\n\n.Block &\na < b\n");

    assert_eq!(doc.doctitle(), Some("Doc [LT]"));

    let section = doc.child_blocks().next().unwrap();
    let crate::blocks::Block::Section(section) = section else {
        panic!("expected a section, got {section:?}");
    };
    assert_eq!(section.section_title(), "Sec [GT]");

    let para = section.child_blocks().next().unwrap();
    assert_eq!(para.title(), Some("Block [AMP]"));
    assert_eq!(para.rendered_content(), Some("a [LT] b"));
}

/// A renderer that overrides [`render_image`] to emit its own markup but
/// reaches the built-in `data-uri` embedding through the inherited
/// [`image_uri`](InlineRenderer::image_uri).
///
/// [`render_image`]: InlineRenderer::render_image
#[derive(Debug)]
struct FigureImages;

impl InlineRenderer for FigureImages {
    fn render_image(&self, image: &Image<'_>, context: &RenderContext, dest: &mut String) {
        // `image_uri` is not overridden, so this inherits the crate's data-uri
        // embedding, which reads the image bytes through the registered
        // `ImageFileHandler` — behavior a custom renderer previously could not
        // reproduce.
        let uri = self.image_uri(image.target.as_ref(), None, context);

        dest.push_str(&format!(
            r#"<figure data-src="{uri}">{alt}</figure>"#,
            alt = image.alt.as_deref().unwrap_or_default()
        ));
    }
}

#[test]
fn inherited_image_uri_embeds_data_uri_for_a_custom_renderer() {
    // Below `Secure`, with `data-uri` set and a handler registered, the
    // inherited `image_uri` embeds the image as a `data:` URI — so a custom
    // renderer that only reshapes the surrounding markup still gets embedding.
    let doc = Parser::default()
        .with_inline_renderer(FigureImages)
        .with_safe_mode(SafeMode::Server)
        .with_intrinsic_attribute_bool("data-uri", true, ModificationContext::Anywhere)
        .with_intrinsic_attribute("imagesdir", "fixtures", ModificationContext::Anywhere)
        .with_image_file_handler(ImageFileHandlerFixture::from_pairs([(
            "fixtures/circle.svg",
            CIRCLE_SVG.as_bytes(),
        )]))
        .parse("image:circle.svg[Tiger]");

    assert_eq!(
        rendered(&doc),
        format!(
            r#"<figure data-src="data:image/svg+xml;base64,{CIRCLE_SVG_BASE64}">Tiger</figure>"#
        )
    );
}

/// Renders `source` below `Secure`, with `circle.svg` available under
/// `fixtures/` from both file handlers and with `data-uri` set or unset.
fn render_with_both_handlers(source: &str, data_uri: bool) -> String {
    let doc = Parser::default()
        .with_safe_mode(SafeMode::Safe)
        .with_intrinsic_attribute_bool("data-uri", data_uri, ModificationContext::Anywhere)
        .with_intrinsic_attribute("imagesdir", "fixtures", ModificationContext::Anywhere)
        .with_image_file_handler(ImageFileHandlerFixture::from_pairs([(
            "fixtures/circle.svg",
            CIRCLE_SVG.as_bytes(),
        )]))
        .with_svg_file_handler(SvgFileHandlerFixture::from_pairs([(
            "fixtures/circle.svg",
            CIRCLE_SVG,
        )]))
        .parse(source);

    rendered(&doc)
}

#[test]
fn inline_svg_is_embedded_whether_or_not_data_uri_is_set() {
    // The SVG handler must be asked for the file's path, not for the `data:`
    // URI that the image handler's bytes would make.
    let svg = CIRCLE_SVG.get(CIRCLE_SVG.find("<svg").unwrap()..).unwrap();
    let expected = format!(r#"<span class="image">{svg}</span>"#);

    for source in [
        "image:circle.svg[Tiger,opts=inline]",
        // A target restored from a passthrough resolves by its own route.
        "image:pass:[circle].svg[Tiger,opts=inline]",
        // So does one with an `imagesdir` of its own.
        "image:circle.svg[Tiger,opts=inline,imagesdir=fixtures]",
    ] {
        for data_uri in [false, true] {
            assert_eq!(
                render_with_both_handlers(source, data_uri),
                expected,
                "{source} with data-uri={data_uri}"
            );
        }
    }
}

#[test]
fn interactive_svg_and_its_fallback_still_embed_data_uris() {
    assert_eq!(
        render_with_both_handlers(
            "image:circle.svg[Tiger,opts=interactive,fallback=circle.svg]",
            true
        ),
        format!(
            concat!(
                r#"<span class="image"><object type="image/svg+xml" "#,
                r#"data="data:image/svg+xml;base64,{base64}">"#,
                r#"<img src="data:image/svg+xml;base64,{base64}" alt="Tiger">"#,
                r#"</object></span>"#,
            ),
            base64 = CIRCLE_SVG_BASE64
        )
    );
}

#[test]
fn file_handler_accessors_expose_registered_handlers() {
    // A parser with no handlers reports none.
    let bare = Parser::default();
    assert!(bare.image_file_handler().is_none());
    assert!(bare.svg_file_handler().is_none());

    // Once registered, the handlers are reachable — and usable — through the
    // public accessors, so a renderer that resolves asset URIs itself can read
    // the same bytes the built-in renderer would.
    let parser = Parser::default()
        .with_image_file_handler(ImageFileHandlerFixture::from_pairs([(
            "fixtures/circle.svg",
            CIRCLE_SVG.as_bytes(),
        )]))
        .with_svg_file_handler(SvgFileHandlerFixture::from_pairs([(
            "fixtures/circle.svg",
            CIRCLE_SVG,
        )]));

    let image_handler = parser
        .image_file_handler()
        .expect("image file handler should be registered");

    assert_eq!(
        image_handler.resolve_image(&ImageContext::new(
            "fixtures/circle.svg",
            &parser.render_context()
        )),
        Some(CIRCLE_SVG.as_bytes().to_vec())
    );

    let svg_handler = parser
        .svg_file_handler()
        .expect("SVG file handler should be registered");

    assert_eq!(
        svg_handler.resolve_svg(&SvgContext::new(
            "fixtures/circle.svg",
            &parser.render_context()
        )),
        Some(CIRCLE_SVG.to_string())
    );

    // The same two handlers are reachable from a `RenderContext`, which is
    // what actually matters: a renderer is handed a context rather than a
    // parser, so these accessors — not the `Parser` ones above — are how a
    // custom `InlineRenderer` reads an asset the way the built-in
    // one does.
    let context = parser.render_context();

    assert_eq!(
        context
            .image_file_handler()
            .expect("image file handler should be reachable from the context")
            .resolve_image(&ImageContext::new("fixtures/circle.svg", &context)),
        Some(CIRCLE_SVG.as_bytes().to_vec())
    );

    assert_eq!(
        context
            .svg_file_handler()
            .expect("SVG file handler should be reachable from the context")
            .resolve_svg(&SvgContext::new("fixtures/circle.svg", &context)),
        Some(CIRCLE_SVG.to_string())
    );

    // And a context from a parser with none registered reports none, so the
    // accessors are not merely returning something non-`None`.
    let bare_context = bare.render_context();

    assert!(bare_context.image_file_handler().is_none());
    assert!(bare_context.svg_file_handler().is_none());
}

/// A renderer that overrides nothing, so every substitution falls through to
/// the inherited default. Its output must match the built-in
/// [`HtmlInlineRenderer`] exactly.
///
/// [`HtmlInlineRenderer`]: crate::parser::HtmlInlineRenderer
#[derive(Debug)]
struct InheritEverything;

impl InlineRenderer for InheritEverything {}

/// Applies `step` to `source` twice — once through the default (HTML) renderer
/// and once through [`InheritEverything`] — with the same parser configuration,
/// and asserts the two rendered outputs are identical. Because every default
/// method body delegates to the built-in HTML renderer, a mismatch means a
/// default no longer reproduces the HTML output it promises.
fn assert_inherits_html(
    source: &str,
    step: SubstitutionStep,
    configure: impl Fn(Parser) -> Parser,
) {
    let render = |parser: &Parser| {
        let mut content = Content::from_span(Span::new(source));
        crate::content::SubstitutionGroup::Custom(vec![step]).apply(&mut content, parser, None);
        content.rendered().to_string()
    };

    let expected = render(&configure(Parser::default()));
    let actual = render(&configure(Parser::default()).with_inline_renderer(InheritEverything));

    assert_eq!(
        actual, expected,
        "mismatch rendering {source:?} via {step:?}"
    );
}

#[test]
fn an_empty_renderer_matches_the_html_renderer_for_every_substitution() {
    let plain = |p: Parser| p;

    // Set the `experimental` attribute so the UI macros (`btn`/`kbd`/`menu`)
    // are recognized rather than passed through literally.
    let experimental = |p: Parser| {
        p.with_intrinsic_attribute_bool("experimental", true, ModificationContext::Anywhere)
    };

    // One case per default method body, driving the substitution step that
    // reaches it. Each exercises the inherited default and confirms it
    // delegates to the built-in HTML renderer.
    assert_inherits_html("a < b & c > d", SubstitutionStep::SpecialCharacters, plain);
    assert_inherits_html(
        "(C) (R) (TM) -- ... -> <- => <= it's",
        SubstitutionStep::CharacterReplacements,
        plain,
    );

    // `#alert#` with a role takes the `<span>` branch of the `Mark` quote type
    // (a bare `#marked#` would use `<mark>`), covering both.
    assert_inherits_html(
        "plain *bold* _em_ `code` #marked# [red]#alert#",
        SubstitutionStep::Quotes,
        plain,
    );

    // A trailing ` +` forces a hard line break, handled in post-replacement.
    assert_inherits_html(
        "first line +\nsecond line",
        SubstitutionStep::PostReplacement,
        plain,
    );

    // A `<N>` callout marker arrives here already special-character-escaped.
    assert_inherits_html("code &lt;1&gt;", SubstitutionStep::Callouts, plain);

    // The macros step reaches the image, icon, link, anchor, index-term, and
    // footnote renderers.
    assert_inherits_html(
        "image:foo.png[Alt,200,100]",
        SubstitutionStep::Macros,
        plain,
    );
    assert_inherits_html("icon:home[]", SubstitutionStep::Macros, plain);
    assert_inherits_html(
        "link:https://example.org[text]",
        SubstitutionStep::Macros,
        plain,
    );
    assert_inherits_html("[[an-anchor]]", SubstitutionStep::Macros, plain);
    assert_inherits_html(
        "a ((visible term)) and (((concealed,term)))",
        SubstitutionStep::Macros,
        plain,
    );
    assert_inherits_html(
        "a footnote:[the note here]",
        SubstitutionStep::Macros,
        plain,
    );

    // The UI macros require the `experimental` attribute.
    assert_inherits_html("press btn:[OK]", SubstitutionStep::Macros, experimental);
    assert_inherits_html("hit kbd:[Ctrl+T]", SubstitutionStep::Macros, experimental);
    assert_inherits_html(
        "open menu:File[Save > As]",
        SubstitutionStep::Macros,
        experimental,
    );
}

#[test]
fn an_empty_renderer_matches_the_html_renderer_for_cross_references() {
    // Cross-reference rendering is deferred past the macros step to reference
    // resolution, so it is exercised through a full parse rather than a single
    // substitution step. The document has one resolved reference (to the
    // anchored target) and one unresolved reference, covering both branches.
    let source = concat!(
        "[[the-target]]The target paragraph.\n\n",
        "See <<the-target>> and <<missing>>.\n",
    );

    let default_doc = Parser::default().parse(source);

    let inherit_doc = Parser::default()
        .with_inline_renderer(InheritEverything)
        .parse(source);

    assert_eq!(
        rendered_paragraphs(&inherit_doc),
        rendered_paragraphs(&default_doc)
    );
}

/// A renderer whose cross-references show the `marker` document attribute as
/// the [`RenderContext`] it is handed reports it, so a test can see *which*
/// document state a deferred rendering ran under.
#[derive(Debug)]
struct MarkerXrefs;

impl InlineRenderer for MarkerXrefs {
    fn render_xref(
        &self,
        params: &crate::parser::XrefRenderParams,
        context: &RenderContext,
        dest: &mut String,
    ) {
        dest.push_str(&format!(
            "[xref {} marker={}]",
            params.target,
            context.attribute_value("marker").as_str().unwrap_or("none")
        ));
    }
}

/// Every footnote's text in `doc`'s catalog, in order.
fn footnote_texts(doc: &crate::Document) -> Vec<String> {
    doc.catalog()
        .footnotes()
        .iter()
        .map(|footnote| footnote.text.clone())
        .collect()
}

#[test]
fn a_footnotes_cross_reference_renders_under_the_state_where_it_was_written() {
    // A footnote's cross-reference is rendered again once references are
    // resolved, after the parse has moved past the `:marker: two` below. It
    // must still see the attributes in effect where the footnote was written.
    let source = concat!(
        ":marker: one\n",
        "\n",
        "See footnote:[the <<_section>> section].\n",
        "\n",
        ":marker: two\n",
        "\n",
        "== Section\n",
        "\n",
        "Body.\n",
    );

    let expected = vec!["the [xref _section marker=one] section".to_owned()];

    let doc = Parser::default()
        .with_inline_renderer(MarkerXrefs)
        .parse(source);

    assert_eq!(footnote_texts(&doc), expected);

    // And again through an explicit resolution sweep after the parse, with no
    // parser left to read state from.
    let mut doc = Parser::default()
        .with_inline_renderer(MarkerXrefs)
        .parse_deferred(source);

    let catalog = doc.catalog().clone();
    let resolver = crate::parser::CatalogResolver::new(&catalog);
    doc.resolve_references(&resolver, &MarkerXrefs);

    assert_eq!(footnote_texts(&doc), expected);
}

#[test]
fn a_carried_titles_cross_reference_renders_under_the_state_where_it_was_written() {
    // A block title carried across a section heading is rendered again when
    // references are resolved — after the parse has reached `:marker: two`. It
    // must still render under the attributes in effect where it was written.
    let doc = Parser::default()
        .with_inline_renderer(MarkerXrefs)
        .parse(concat!(
            ":marker: one\n",
            "\n",
            ".See <<_section>>\n",
            "== Section\n",
            "\n",
            "Body.\n",
            "\n",
            ":marker: two\n",
        ));

    let Some(crate::blocks::Block::Section(section)) = doc.child_blocks().next() else {
        panic!("expected a section block");
    };

    let title = section
        .child_blocks()
        .next()
        .expect("expected the section's first child block")
        .title()
        .expect("expected the carried title");

    assert_eq!(title, "See [xref _section marker=one]");
}
