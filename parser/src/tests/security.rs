//! Regression tests for HTML-attribute-breakout and script-URI injection when
//! rendering untrusted AsciiDoc to HTML.
//!
//! These behaviors are a deliberate divergence from Ruby Asciidoctor (which
//! does neither the quote-escaping nor the scheme rejection exercised here), so
//! they live outside the `asciidoctor_rb` faithfulness suite.
//!
//! Two properties are covered:
//!
//!   * every `href`/`target`, the link `id`/`class`, the image and icon
//!     `class`/`title`/`width`/`height` attributes, and the quoted-text `class`
//!     (role) attribute escape the `"` delimiter, so a stray quote cannot close
//!     the attribute and inject further markup; and
//!   * the explicit `link:` macro, the `image:`/`icon:` `link=` attribute, and
//!     inter-document cross references reject destinations whose scheme could
//!     execute script (`javascript:`, `data:`, `vbscript:`) — read as a browser
//!     reads the `href`, so character references and embedded tabs or newlines
//!     cannot hide the scheme — rendering them as inert source text (or, for an
//!     image or icon, without the wrapping link) rather than a live link.
//!
//! The values reaching the renderer are already special-character-escaped
//! (`< > &`) by the substitution pipeline, so the tests also confirm that the
//! added escaping does not double-escape those characters.

use crate::{
    Parser,
    blocks::{Block, FindBlocks, SimpleBlock},
    content::{Content, SubstitutionGroup, SubstitutionStep},
    parser::ModificationContext,
    warnings::WarningKind,
};

/// Renders `src` as a document and returns the first paragraph's rendered HTML.
fn render_paragraph(src: &str) -> String {
    let mut parser = Parser::default();
    let doc = parser.parse(src);

    fn walk<'a>(mut blocks: impl Iterator<Item = &'a Block<'a>>) -> Option<&'a SimpleBlock<'a>> {
        blocks.find_map(|block| {
            if let Block::Simple(simple) = block {
                Some(simple)
            } else {
                walk(block.child_blocks())
            }
        })
    }

    walk(doc.child_blocks())
        .expect("expected at least one simple block")
        .content()
        .rendered()
        .to_string()
}

/// Renders `src` through the special-characters and macros substitution steps
/// (the two steps relevant to icon rendering) with the given `icons` attribute
/// value, mirroring the real pipeline's pre-escaping of `< > &`.
fn render_icon(src: &str, icons: &str) -> String {
    let mut content = Content::from_span(crate::Span::new(src));

    let parser =
        Parser::default().with_intrinsic_attribute("icons", icons, ModificationContext::ApiOnly);

    SubstitutionGroup::Custom(vec![
        SubstitutionStep::SpecialCharacters,
        SubstitutionStep::Macros,
    ])
    .apply(&mut content, &parser, None);

    content.rendered().to_string()
}

/// Renders `src` through the special-characters and macros substitution steps
/// with a default parser, mirroring the real pipeline's pre-escaping of
/// `< > &`. Used for the `image:` macro, whose `src`/`link` handling needs no
/// document attribute.
fn render_macros(src: &str) -> String {
    let mut content = Content::from_span(crate::Span::new(src));
    let parser = Parser::default();

    SubstitutionGroup::Custom(vec![
        SubstitutionStep::SpecialCharacters,
        SubstitutionStep::Macros,
    ])
    .apply(&mut content, &parser, None);

    content.rendered().to_string()
}

// ---- Link target escaping --------------------------------------------------

#[test]
fn link_target_escapes_quote_delimiter() {
    // A stray `"` in the target must not close the `href` attribute and let an
    // event handler be injected after it.
    assert_eq!(
        render_paragraph(r#"link:x"onmouseover=alert(1)//[click]"#),
        r#"<a href="x&quot;onmouseover=alert(1)//">click</a>"#
    );
}

#[test]
fn link_target_does_not_double_escape_special_characters() {
    // `< > &` arrive already escaped from the special-characters step; the
    // added quote-escaping must leave them singly escaped.
    assert_eq!(
        render_paragraph("link:/a<b>&c[txt]"),
        r#"<a href="/a&lt;b&gt;&amp;c">txt</a>"#
    );
}

#[test]
fn link_target_preserves_single_escaped_ampersand_in_query() {
    assert_eq!(
        render_paragraph("link:/search?a=1&b=2[txt]"),
        r#"<a href="/search?a=1&amp;b=2">txt</a>"#
    );
}

#[test]
fn link_id_class_and_target_escape_quote_delimiter() {
    // The `href` and `title` were escaped from the start; the `id`, each role
    // joined into the `class`, and the `window`'s `target` reach the same
    // attribute row by the same author-supplied route, so a `"` in any of them
    // must be escaped rather than close the attribute it sits in.
    assert_eq!(
        render_paragraph(r#"link:x[txt,id='a"b',role='c"d',window='e"f']"#),
        r#"<a href="x" id="a&quot;b" class="c&quot;d" target="e&quot;f">txt</a>"#
    );
}

#[test]
fn link_class_does_not_double_escape_special_characters() {
    // `< > &` arrive already escaped from the special-characters step; the
    // added quote-escaping must leave them singly escaped, as it does for the
    // `href` above.
    assert_eq!(
        render_paragraph("link:x[txt,role='a<b&c']"),
        r#"<a href="x" class="a&lt;b&amp;c">txt</a>"#
    );
}

// ---- Cross-reference target escaping ---------------------------------------

#[test]
fn xref_unresolved_target_escapes_quote_delimiter() {
    assert_eq!(
        render_paragraph(r#"xref:foo"onmouseover=alert(1)//[txt]"#),
        r##"<a href="#foo&quot;onmouseover=alert(1)//">txt</a>"##
    );
}

#[test]
fn xref_unresolved_target_does_not_double_escape_special_characters() {
    assert_eq!(
        render_paragraph("xref:foo<bar>[txt]"),
        r##"<a href="#foo&lt;bar&gt;">txt</a>"##
    );
}

// ---- Quoted-text role (class) escaping -------------------------------------

#[test]
fn quoted_positional_role_class_escapes_quote_delimiter() {
    // A single-quoted positional role is applied verbatim (quotes included) to
    // the `class` attribute, so a `"` inside it must not close the attribute
    // and inject an event handler.
    assert_eq!(
        render_paragraph(r#"['x" onmouseover="y']*bold*"#),
        r#"<strong class="'x&quot; onmouseover=&quot;y'">bold</strong>"#
    );
}

#[test]
fn passthrough_quoted_positional_role_class_escapes_quote_delimiter() {
    // Same guarantee on the inline-passthrough restore path.
    assert_eq!(
        render_paragraph(r#"['x" onmouseover="y']++text++"#),
        r#"<span class="'x&quot; onmouseover=&quot;y'">text</span>"#
    );
}

#[test]
fn named_role_class_escapes_quote_delimiter() {
    // A single-quoted `role=` value can also carry a literal `"`.
    assert_eq!(
        render_paragraph(r#"[role='a"b']*bold*"#),
        r#"<strong class="a&quot;b">bold</strong>"#
    );
}

#[test]
fn quoted_positional_role_class_does_not_double_escape_special_characters() {
    // `< > &` arrive already escaped for the constrained path; the added
    // quote-escaping must leave them singly escaped.
    assert_eq!(
        render_paragraph("['a<b&c']*bold*"),
        r#"<strong class="'a&lt;b&amp;c'">bold</strong>"#
    );
}

// ---- Icon attribute escaping -----------------------------------------------

#[test]
fn icon_font_class_and_title_escape_quote_delimiter() {
    // `size` and `title` (escaped `"` inside quoted values) feed the
    // `class`/`title` attributes of the font `<i>`; each must escape the quote.
    assert_eq!(
        render_icon(r#"icon:home[size="2x\"y",title="a\"b"]"#, "font"),
        r#"<span class="icon"><i class="fa fa-home fa-2x&quot;y" title="a&quot;b"></i></span>"#
    );
}

#[test]
fn icon_image_dimensions_and_title_escape_quote_delimiter() {
    // width/height/title (escaped `"` inside quoted values) feed the `<img>`
    // attributes; each must escape the quote.
    assert_eq!(
        render_icon(r#"icon:home[width="1\"x",height="2\"y",title="a\"b"]"#, ""),
        r#"<span class="icon"><img src="./images/icons/home.png" alt="home" width="1&quot;x" height="2&quot;y" title="a&quot;b"></span>"#
    );
}

#[test]
fn icon_image_src_escapes_quote_delimiter() {
    // A `"` in the icon target reaches the resolved `src`; it must be escaped
    // so it cannot break out of the `src` attribute.
    assert_eq!(
        render_icon(r#"icon:a"x[]"#, ""),
        r#"<span class="icon"><img src="./images/icons/a&quot;x.png" alt="a&quot;x"></span>"#
    );
}

// ---- Image src / dimensions / link escaping --------------------------------

#[test]
fn image_src_escapes_quote_delimiter() {
    // A `"` in the image target reaches `src`; it must be escaped like the icon
    // `src` above (the `alt` beside it was already escaped).
    assert_eq!(
        render_macros(r#"image:a"x.png[alt]"#),
        r#"<span class="image"><img src="a&quot;x.png" alt="alt"></span>"#
    );
}

#[test]
fn image_width_escapes_quote_delimiter() {
    assert_eq!(
        render_macros(r#"image:x.png[alt,width="1\"y"]"#),
        r#"<span class="image"><img src="x.png" alt="alt" width="1&quot;y"></span>"#
    );
}

#[test]
fn image_link_href_escapes_quote_delimiter() {
    // An author-supplied `link=` value becomes the wrapping anchor's `href`.
    assert_eq!(
        render_macros(r#"image:x.png[alt,link="a\"b"]"#),
        r#"<span class="image"><a class="image" href="a&quot;b"><img src="x.png" alt="alt"></a></span>"#
    );
}

#[test]
fn image_link_self_escapes_src_and_href_without_double_escaping() {
    // `link=self` resolves the anchor `href` to the image's own `src`. Both the
    // `href` and the `src` must be escaped exactly once (a `&quot;`, never a
    // double-escaped `&amp;quot;`).
    assert_eq!(
        render_macros(r#"image:a"x.png[alt,link=self]"#),
        r#"<span class="image"><a class="image" href="a&quot;x.png"><img src="a&quot;x.png" alt="alt"></a></span>"#
    );
}

#[test]
fn image_wrapper_class_and_link_target_escape_quote_delimiter() {
    // The `<span class="image …">` wrapper joins the author's own roles (and a
    // `float=`) into a `class`, and a `link=` may carry a `window=` whose value
    // becomes the anchor's `target`. Both are author-supplied and take the same
    // quote escape the `href` beside them already takes.
    assert_eq!(
        render_macros(r#"image:x.png[alt,role='a"b',link=y,window='c"d']"#),
        r#"<span class="image a&quot;b"><a class="image" href="y" target="c&quot;d"><img src="x.png" alt="alt"></a></span>"#
    );
}

#[test]
fn image_link_with_dangerous_scheme_drops_the_wrapping_link() {
    // Escaping the `"` cannot neutralize a script URI, so a dangerous `link=`
    // destination is rejected: the image is rendered without the wrapping
    // anchor rather than with a live `javascript:` href.
    assert_eq!(
        render_macros("image:safe.png[alt,link=javascript:alert(1)]"),
        r#"<span class="image"><img src="safe.png" alt="alt"></span>"#
    );
}

#[test]
fn image_link_dangerous_scheme_records_a_warning() {
    let mut parser = Parser::default();
    let doc = parser.parse("image:safe.png[alt,link=javascript:alert(1)]");

    let warnings: Vec<_> = doc.warnings().collect();
    assert_eq!(warnings.len(), 1);
    assert_eq!(
        warnings[0].kind,
        WarningKind::UnsafeLinkSchemeRejected {
            target: "javascript:alert(1)".to_string()
        }
    );
}

#[test]
fn image_link_dangerous_scheme_rejection_is_case_insensitive() {
    assert_eq!(
        render_macros("image:safe.png[alt,link=JavaScript:alert(1)]"),
        r#"<span class="image"><img src="safe.png" alt="alt"></span>"#
    );
}

#[test]
fn icon_link_with_dangerous_scheme_drops_the_wrapping_link() {
    // The same rejection applies to the `icon:` macro's `link=` attribute.
    assert_eq!(
        render_icon("icon:home[link=javascript:alert(1)]", ""),
        r#"<span class="icon"><img src="./images/icons/home.png" alt="home"></span>"#
    );
}

#[test]
fn icon_link_self_with_dangerous_target_drops_the_wrapping_link() {
    // A dangerous `icon:` target that `link=self` would promote into the anchor
    // `href` is rejected too; the icon `<img>` is left intact. (The resolved
    // `src` gains the default `.png` icon extension.)
    assert_eq!(
        render_icon("icon:javascript:alert(1)[link=self]", ""),
        r#"<span class="icon"><img src="javascript:alert(1).png" alt="javascript:alert(1)"></span>"#
    );
}

#[test]
fn font_icon_link_self_with_dangerous_target_keeps_literal_self_without_warning() {
    // A font icon has no `src`, so `link=self` resolves to the literal `self`
    // (a harmless relative URL), not to the dangerous target. Nothing is
    // rejected, so no `UnsafeLinkSchemeRejected` warning is recorded.
    assert_eq!(
        render_icon("icon:javascript:alert(1)[link=self]", "font"),
        r#"<span class="icon"><a class="image" href="self"><i class="fa fa-javascript:alert(1)"></i></a></span>"#
    );

    let mut parser =
        Parser::default().with_intrinsic_attribute("icons", "font", ModificationContext::ApiOnly);
    let doc = parser.parse("icon:javascript:alert(1)[link=self]");

    assert_eq!(doc.warnings().count(), 0);
}

#[test]
fn image_link_self_is_not_rejected() {
    // `link=self` names the image's own (safe) `src`, so it stays a live link.
    assert_eq!(
        render_macros("image:safe.png[alt,link=self]"),
        r#"<span class="image"><a class="image" href="safe.png"><img src="safe.png" alt="alt"></a></span>"#
    );
}

#[test]
fn image_link_self_with_dangerous_target_drops_the_wrapping_link() {
    // A `javascript:` target is harmless in `<img src>` (a `src` does not
    // execute script), but `link=self` would otherwise promote it into a live
    // `href`. The anchor is dropped while the `<img>` is left intact.
    assert_eq!(
        render_macros("image:javascript:alert(1)[alt,link=self]"),
        r#"<span class="image"><img src="javascript:alert(1)" alt="alt"></span>"#
    );
}

#[test]
fn image_link_self_with_dangerous_target_records_a_warning() {
    let mut parser = Parser::default();
    let doc = parser.parse("image:javascript:alert(1)[alt,link=self]");

    let warnings: Vec<_> = doc.warnings().collect();
    assert_eq!(warnings.len(), 1);
    assert_eq!(
        warnings[0].kind,
        WarningKind::UnsafeLinkSchemeRejected {
            target: "javascript:alert(1)".to_string()
        }
    );
}

#[test]
fn image_link_self_with_data_text_html_target_drops_the_wrapping_link() {
    // A `data:` target is dual-use: `data:image/*` is a legitimate image
    // source, but `data:text/html,…` is not, and would be a live script URI in
    // the self-href. Only the anchor is dropped. (The `<` `>` reaching the
    // `src` are escaped by the special-characters step.)
    assert_eq!(
        render_macros("image:data:text/html,<script>alert(1)</script>[alt,link=self]"),
        r#"<span class="image"><img src="data:text/html,&lt;script&gt;alert(1)&lt;/script&gt;" alt="alt"></span>"#
    );
}

#[test]
fn image_link_self_dangerous_target_rejection_is_case_insensitive() {
    assert_eq!(
        render_macros("image:JavaScript:alert(1)[alt,link=self]"),
        r#"<span class="image"><img src="JavaScript:alert(1)" alt="alt"></span>"#
    );
}

#[test]
fn image_link_self_with_inline_raster_data_image_target_stays_a_live_link() {
    // A raster `data:image/*` is a legitimate image source that displays (never
    // executes) when navigated to, so an author-supplied inline image target
    // keeps its `link=self` anchor (the same exemption that lets an embedded
    // `data-uri` image link to itself).
    assert_eq!(
        render_macros("image:data:image/png;base64,iVBORw0KGgo=[alt,link=self]"),
        r#"<span class="image"><a class="image" href="data:image/png;base64,iVBORw0KGgo="><img src="data:image/png;base64,iVBORw0KGgo=" alt="alt"></a></span>"#
    );
}

#[test]
fn image_link_self_with_author_supplied_svg_data_uri_drops_the_wrapping_link() {
    // An SVG opened as a top-level document runs its embedded script, so an
    // author-supplied `data:image/svg+xml` target — which `link=self` would
    // promote into a followable `href` — is rejected, unlike a raster data URI
    // (above) or a trusted embedded SVG (which is resolved from a file target,
    // not passed through as a URI). Only the anchor is dropped. (The `<` `>`
    // reaching the `src` are escaped by the special-characters step.)
    assert_eq!(
        render_macros("image:data:image/svg+xml,<svg onload='alert(1)'></svg>[alt,link=self]"),
        // The space in the target is percent-encoded in the resolved `src`.
        r#"<span class="image"><img src="data:image/svg+xml,&lt;svg%20onload='alert(1)'&gt;&lt;/svg&gt;" alt="alt"></span>"#
    );
}

#[test]
fn image_link_self_with_author_supplied_svg_data_uri_records_a_warning() {
    let mut parser = Parser::default();
    let doc = parser.parse("image:data:image/svg+xml,<svg onload='alert(1)'></svg>[alt,link=self]");

    let warnings: Vec<_> = doc.warnings().collect();
    assert_eq!(warnings.len(), 1);
    assert_eq!(
        warnings[0].kind,
        WarningKind::UnsafeLinkSchemeRejected {
            target: "data:image/svg+xml,&lt;svg onload='alert(1)'&gt;&lt;/svg&gt;".to_string()
        }
    );
}

// ---- Dangerous-scheme rejection (explicit `link:` macro) -------------------

#[test]
fn link_macro_neutralizes_javascript_scheme() {
    // A script URI cannot be made safe by escaping, so the macro is left as
    // inert source text instead of becoming a live link.
    assert_eq!(
        render_paragraph("link:javascript:alert(1)[click]"),
        "link:javascript:alert(1)[click]"
    );
}

#[test]
fn link_macro_scheme_rejection_is_case_insensitive() {
    assert_eq!(
        render_paragraph("link:JavaScript:alert(1)[click]"),
        "link:JavaScript:alert(1)[click]"
    );
}

#[test]
fn link_macro_neutralizes_data_scheme() {
    // The `<script>` is already escaped by the special-characters step, so the
    // literal text that survives is inert.
    assert_eq!(
        render_paragraph("link:data:text/html,<script>alert(1)</script>[click]"),
        "link:data:text/html,&lt;script&gt;alert(1)&lt;/script&gt;[click]"
    );
}

#[test]
fn link_macro_neutralizes_vbscript_scheme() {
    assert_eq!(
        render_paragraph("link:vbscript:msgbox(1)[click]"),
        "link:vbscript:msgbox(1)[click]"
    );
}

#[test]
fn link_macro_neutralizes_scheme_with_authority_separator() {
    assert_eq!(
        render_paragraph("link:javascript://alert(1)[click]"),
        "link:javascript://alert(1)[click]"
    );
}

// ---- Legitimate targets remain live links ----------------------------------

#[test]
fn link_macro_allows_relative_path() {
    assert_eq!(
        render_paragraph("link:/home.html[Home]"),
        r#"<a href="/home.html">Home</a>"#
    );
}

#[test]
fn link_macro_allows_https_scheme() {
    assert_eq!(
        render_paragraph("link:https://example.com[x]"),
        r#"<a href="https://example.com">x</a>"#
    );
}

#[test]
fn mailto_macro_is_not_rejected() {
    assert_eq!(
        render_paragraph("mailto:a@b.com[mail]"),
        r#"<a href="mailto:a@b.com">mail</a>"#
    );
}

#[test]
fn link_macro_allows_target_that_merely_starts_with_scheme_letters() {
    // A target whose leading characters coincide with a dangerous scheme name
    // but is not that scheme (no delimiting colon) must still render.
    assert_eq!(
        render_paragraph("link:javascriptfoo.html[x]"),
        r#"<a href="javascriptfoo.html">x</a>"#
    );
}

#[test]
fn link_macro_allows_nonstandard_scheme_that_is_not_dangerous() {
    assert_eq!(
        render_paragraph("link:mydata:thing[x]"),
        r#"<a href="mydata:thing">x</a>"#
    );
}

// ---- Rejection is reported as a warning ------------------------------------

#[test]
fn rejected_scheme_records_a_warning() {
    let mut parser = Parser::default();
    let doc = parser.parse("link:javascript:alert(1)[click]");

    let warnings: Vec<_> = doc.warnings().collect();
    assert_eq!(warnings.len(), 1);
    assert_eq!(
        warnings[0].kind,
        WarningKind::UnsafeLinkSchemeRejected {
            target: "javascript:alert(1)".to_string()
        }
    );
    assert_eq!(warnings[0].location.line(), 1);
}

#[test]
fn allowed_link_records_no_warning() {
    let mut parser = Parser::default();
    let doc = parser.parse("link:https://example.com[x]");

    assert_eq!(doc.warnings().count(), 0);
}

// ---- Dangerous-scheme rejection reads the target as a browser does ---------
//
// A character reference in a target reaches the rendered `href` as written,
// and the browser decodes it there; the URL parser then drops embedded tab and
// newline characters. The scheme check has to see the same URL the browser
// does, or these spellings of `javascript:` would pass it.

/// Parses `src` as a document and returns its warnings.
fn warnings_of(src: &str) -> Vec<WarningKind> {
    let mut parser = Parser::default();
    let doc = parser.parse(src);
    doc.warnings().map(|w| w.kind.clone()).collect()
}

#[test]
fn link_macro_neutralizes_decimal_character_reference_scheme() {
    assert_eq!(
        render_paragraph("link:&#106;avascript:alert(1)[b]"),
        "link:&#106;avascript:alert(1)[b]"
    );

    assert_eq!(
        warnings_of("link:&#106;avascript:alert(1)[b]"),
        [WarningKind::UnsafeLinkSchemeRejected {
            target: "&#106;avascript:alert(1)".to_string()
        }]
    );
}

#[test]
fn link_macro_neutralizes_hex_character_reference_scheme() {
    assert_eq!(
        render_paragraph("link:&#x6A;avascript:alert(1)[e]"),
        "link:&#x6A;avascript:alert(1)[e]"
    );

    assert_eq!(
        warnings_of("link:&#x6A;avascript:alert(1)[e]"),
        [WarningKind::UnsafeLinkSchemeRejected {
            target: "&#x6A;avascript:alert(1)".to_string()
        }]
    );
}

#[test]
fn link_macro_neutralizes_named_character_reference_colon() {
    assert_eq!(
        render_paragraph("link:javascript&colon;alert(1)[c]"),
        "link:javascript&colon;alert(1)[c]"
    );

    assert_eq!(
        warnings_of("link:javascript&colon;alert(1)[c]"),
        [WarningKind::UnsafeLinkSchemeRejected {
            target: "javascript&colon;alert(1)".to_string()
        }]
    );
}

#[test]
fn link_macro_neutralizes_scheme_split_by_encoded_tab() {
    assert_eq!(
        render_paragraph("link:java&#09;script:alert(1)[d]"),
        "link:java&#09;script:alert(1)[d]"
    );

    assert_eq!(
        warnings_of("link:java&#09;script:alert(1)[d]"),
        [WarningKind::UnsafeLinkSchemeRejected {
            target: "java&#09;script:alert(1)".to_string()
        }]
    );
}

#[test]
fn link_macro_allows_double_encoded_character_reference() {
    // `&amp;#106;` is the literal text `&#106;` to a browser, so this is a
    // relative path, not a script URI.
    assert_eq!(
        render_paragraph("link:&amp;#106;avascript:alert(1)[ok]"),
        r#"<a href="&amp;#106;avascript:alert(1)">ok</a>"#
    );
}

#[test]
fn image_link_with_character_reference_scheme_drops_the_wrapping_link() {
    let src = r#"image:x.png[a,link="&#106;avascript:alert(1)"]"#;

    assert_eq!(
        render_paragraph(src),
        r#"<span class="image"><img src="x.png" alt="a"></span>"#
    );

    assert_eq!(
        warnings_of(src),
        [WarningKind::UnsafeLinkSchemeRejected {
            target: "&#106;avascript:alert(1)".to_string()
        }]
    );
}

#[test]
fn image_link_with_scheme_split_by_literal_tab_drops_the_wrapping_link() {
    let src = "image:x.png[a,link=\"java\tscript:alert(1)\"]";

    assert_eq!(
        render_paragraph(src),
        r#"<span class="image"><img src="x.png" alt="a"></span>"#
    );

    assert_eq!(
        warnings_of(src),
        [WarningKind::UnsafeLinkSchemeRejected {
            target: "java\tscript:alert(1)".to_string()
        }]
    );
}

#[test]
fn font_icon_link_with_character_reference_scheme_drops_the_wrapping_link() {
    let src = ":icons: font\n\nicon:x[link=&#106;avascript:x]";

    assert_eq!(
        render_paragraph(src),
        r#"<span class="icon"><i class="fa fa-x"></i></span>"#
    );

    assert_eq!(
        warnings_of(src),
        [WarningKind::UnsafeLinkSchemeRejected {
            target: "&#106;avascript:x".to_string()
        }]
    );
}

#[test]
fn secure_mode_include_with_character_reference_scheme_is_not_linked() {
    // At `SafeMode::Secure` (the default) an include directive becomes a
    // `link:` macro, which then rejects the encoded script URI.
    let src = "include::&#106;avascript:alert(1)[]";

    assert_eq!(
        render_paragraph(src),
        "link:&#106;avascript:alert(1)[role=include]"
    );

    assert_eq!(
        warnings_of(src),
        [WarningKind::UnsafeLinkSchemeRejected {
            target: "&#106;avascript:alert(1)".to_string()
        }]
    );
}

// ---- Dangerous-scheme rejection (cross references) -------------------------
//
// An inter-document cross reference composes its `href` from the target's path
// verbatim. Ruby Asciidoctor emits whatever that composes to; this crate
// rejects a composed `href` with a dangerous scheme and leaves the reference
// literal, as it does for the `link:` macro.

#[test]
fn xref_macro_neutralizes_javascript_path() {
    let src = "xref:javascript:alert(document.domain)//#x[t]";

    assert_eq!(render_paragraph(src), src);

    assert_eq!(
        warnings_of(src),
        [WarningKind::UnsafeLinkSchemeRejected {
            target: "javascript:alert(document.domain)//.html#x".to_string()
        }]
    );
}

#[test]
fn xref_shorthand_neutralizes_javascript_path() {
    let src = "<<javascript:alert(1)//#x,t>>";

    assert_eq!(
        render_paragraph(src),
        "&lt;&lt;javascript:alert(1)//#x,t&gt;&gt;"
    );

    assert_eq!(
        warnings_of(src),
        [WarningKind::UnsafeLinkSchemeRejected {
            target: "javascript:alert(1)//.html#x".to_string()
        }]
    );
}

#[test]
fn xref_macro_neutralizes_vbscript_path() {
    let src = "xref:vbscript:x#y[t]";

    assert_eq!(render_paragraph(src), src);

    assert_eq!(
        warnings_of(src),
        [WarningKind::UnsafeLinkSchemeRejected {
            target: "vbscript:x.html#y".to_string()
        }]
    );
}

#[test]
fn xref_macro_neutralizes_character_reference_path() {
    // A target cannot start with `&` (Asciidoctor's `InlineXrefMacroRx` admits
    // only a word character or one of `#`, `/`, `.`, `:`, `{` there), so a
    // character reference that would spell out a scheme is never read as a
    // target at all: the macro stays literal text.
    let src = "xref:&#106;avascript:alert(1)//x.adoc[t]";

    assert_eq!(render_paragraph(src), src);
    assert!(warnings_of(src).is_empty());
}

#[test]
fn xref_neutralizes_javascript_relfileprefix() {
    // The scheme can come from the `relfileprefix` the path is composed with,
    // not only from the target itself.
    let src = ":relfileprefix: javascript:alert(1)//\n\nxref:doc#frag[t]";

    assert_eq!(render_paragraph(src), "xref:doc#frag[t]");

    assert_eq!(
        warnings_of(src),
        [WarningKind::UnsafeLinkSchemeRejected {
            target: "javascript:alert(1)//doc.html#frag".to_string()
        }]
    );
}

#[test]
fn xref_to_another_document_remains_a_live_link() {
    let src = ":relfileprefix: ../\n\nxref:other.adoc#frag[ok]";

    assert_eq!(
        render_paragraph(src),
        r#"<a href="../other.html#frag">ok</a>"#
    );

    assert!(warnings_of(src).is_empty());
}

#[test]
fn image_link_self_with_encoded_svg_data_uri_drops_the_wrapping_link() {
    // The target is not URI-ish as written (it starts with `&`), so it is
    // passed through as a plain path; the browser still reads the resulting
    // `href` as an SVG data URI, whose script runs when the link is followed.
    let src = "image:&#100;ata:image/svg+xml,%3Csvg%20onload=alert(1)%3E[alt,link=self]";

    assert_eq!(
        render_paragraph(src),
        r#"<span class="image"><img src="&#100;ata:image/svg+xml,%3Csvg%20onload=alert(1)%3E" alt="alt"></span>"#
    );

    assert_eq!(
        warnings_of(src),
        [WarningKind::UnsafeLinkSchemeRejected {
            target: "&#100;ata:image/svg+xml,%3Csvg%20onload=alert(1)%3E".to_string()
        }]
    );
}

#[test]
fn image_link_self_with_svg_data_uri_split_by_literal_tab_drops_the_wrapping_link() {
    let src = "image:da\tta:image/svg+xml,%3Csvg%20onload=alert(1)%3E[alt,link=self]";

    assert_eq!(
        render_paragraph(src),
        "<span class=\"image\"><img src=\"da\tta:image/svg+xml,%3Csvg%20onload=alert(1)%3E\" alt=\"alt\"></span>"
    );

    assert_eq!(warnings_of(src).len(), 1);
}

/// The rendered HTML of the last paragraph `src` produces.
fn render_last_paragraph(src: &str) -> String {
    let doc = Parser::default().parse(src);

    doc.descendant_blocks()
        .filter_map(|block| match block {
            Block::Simple(simple) => Some(simple.content().rendered().to_string()),
            _ => None,
        })
        .last()
        .expect("expected at least one simple block")
}

#[test]
fn block_anchor_reftext_is_escaped_in_xref_text() {
    // An explicit reference text takes Asciidoctor's reftext substitutions
    // (special characters, quotes, replacements) before a cross reference
    // shows it, so markup in it is escaped rather than written into the
    // `<a>` as live HTML (#1677).
    assert_eq!(
        render_last_paragraph("[[a,<img src=x onerror=alert(1)>]]\npara\n\n<<a>>"),
        r##"<a href="#a">&lt;img src=x onerror=alert(1)&gt;</a>"##
    );

    assert_eq!(
        render_last_paragraph("[[a,<b onmouseover=x>B</b> & *C*]]\npara\n\n<<a>>"),
        r##"<a href="#a">&lt;b onmouseover=x&gt;B&lt;/b&gt; &amp; <strong>C</strong></a>"##
    );
}

#[test]
fn reftext_attribute_is_escaped_in_xref_text() {
    // The same for every other explicit spelling: a `reftext=` attribute on a
    // block or a section, and a block anchor above a section title.
    for (src, expected) in [
        (
            "[#a,reftext=\"<i>x</i> & y\"]\npara\n\n<<a>>",
            r##"<a href="#a">&lt;i&gt;x&lt;/i&gt; &amp; y</a>"##,
        ),
        (
            "[reftext=\"R <x>\"]\n== Sec Two\n\n<<_sec_two>>",
            r##"<a href="#_sec_two">R &lt;x&gt;</a>"##,
        ),
        (
            "[[s1,Sec & <One>]]\n== Section\n\n<<s1>>",
            r##"<a href="#s1">Sec &amp; &lt;One&gt;</a>"##,
        ),
        (
            ":xrefstyle: full\n\n[[t,<T> & U]]\n.Title\n====\nx\n====\n\n<<t>>",
            r##"<a href="#t">&lt;T&gt; &amp; U</a>"##,
        ),
    ] {
        assert_eq!(render_last_paragraph(src), expected, "for {src:?}");
    }
}
