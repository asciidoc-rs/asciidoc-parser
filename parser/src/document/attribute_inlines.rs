use std::sync::Arc;

use crate::{content::OwnedContent, inlines::InlineNode};

/// The inline tree of a document attribute's value, returned by
/// [`Document::attribute_inlines`].
///
/// This owns the text that the tree's nodes borrow, so it does not keep the
/// [`Document`] borrowed.
///
/// [`Document`]: crate::Document
/// [`Document::attribute_inlines`]: crate::Document::attribute_inlines
#[derive(Clone)]
pub struct AttributeInlines(Arc<OwnedContent>);

impl AttributeInlines {
    /// Pairs the attribute value `value` with its inline tree: the one in
    /// `recorded`, if that was built for this very value, or else one built
    /// from the value's text.
    pub(crate) fn new(value: &str, recorded: Option<&Arc<OwnedContent>>) -> Self {
        Self(match recorded {
            Some(content) if content.content().rendered_str() == value => Arc::clone(content),
            _ => Arc::new(OwnedContent::attribute_value(value.to_owned())),
        })
    }

    /// Returns the nodes of the tree, which is empty for an empty value.
    ///
    /// Each node's [`Span`] locates it within the text the tree was built
    /// from, not within the document.
    ///
    /// [`Span`]: crate::Span
    pub fn inlines(&self) -> &[InlineNode<'_>] {
        self.0.content().inlines()
    }
}

impl std::fmt::Debug for AttributeInlines {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("AttributeInlines")
            .field(&self.inlines())
            .finish()
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::panic)]
    #![allow(clippy::unwrap_used)]

    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    use crate::{
        Document, HasSpan, Parser, SafeMode,
        blocks::{Block, FindBlocks},
        content::inline_builder::fold_html,
        inlines::{CharRef, InlineNode},
        parser::{HtmlInlineRenderer, ImageContext, ImageFileHandler, ModificationContext},
        warnings::WarningKind,
    };

    /// A compact form of a tree: text as it is, a special character as `&x;`,
    /// raw output as `raw(…)` and a formatted span as `Variant(…)`.
    fn outline(nodes: &[InlineNode<'_>]) -> String {
        nodes
            .iter()
            .map(|node| match node {
                InlineNode::Text { value, .. } => value.to_string(),
                InlineNode::CharRef {
                    value: CharRef::Special(ch),
                    ..
                } => format!("&{ch};"),
                InlineNode::Raw { value, .. } => format!("raw({value})"),
                InlineNode::Styled(styled) => {
                    format!("{:?}({})", styled.variant, outline(&styled.children))
                }
                InlineNode::Footnote(footnote) => {
                    format!("Footnote {}", footnote.number.as_deref().unwrap())
                }
                InlineNode::Ref(ref_) => format!("Ref({})", ref_.target),
                other => panic!("unexpected node {other:?}"),
            })
            .collect()
    }

    /// The outline of the tree of the attribute `name`, having checked that
    /// the tree renders to the attribute's value.
    fn tree(doc: &Document, name: &str) -> String {
        let inlines = doc.attribute_inlines(name).unwrap();

        assert_eq!(
            fold_html(
                inlines.inlines(),
                &HtmlInlineRenderer::new(),
                &Parser::default().render_context()
            ),
            doc.attribute_value(name).as_str().unwrap(),
            "{name}"
        );

        outline(inlines.inlines())
    }

    fn parse(source: &str) -> Document {
        Parser::default().parse(source)
    }

    #[test]
    fn plain_value_is_literal_text() {
        let doc = parse("= T\n:toc-title: *In* this & <that>\n\nBody.");

        assert_eq!(tree(&doc, "toc-title"), "*In* this &&; &<;that&>;");
    }

    #[test]
    fn pass_macro_value_keeps_its_formatting() {
        let doc = parse("= T\n:toc-title: pass:q[*In _this_* guide]\n\nBody.");

        assert_eq!(tree(&doc, "toc-title"), "Strong(In Emphasis(this)) guide");

        // The nodes are located in the text that the macro holds.
        let inlines = doc.attribute_inlines("toc-title").unwrap();
        let span = inlines.inlines().first().unwrap().span();
        assert_eq!(span.data(), "*In _this_*");
        assert_eq!(span.byte_offset(), 0);
    }

    #[test]
    fn continued_pass_macro_value_keeps_its_formatting() {
        let doc = parse("= T\n:x: pass:q[*a* \\\nb]\n\nBody.");

        assert_eq!(tree(&doc, "x"), "Strong(a) b");
    }

    #[test]
    fn pass_macro_without_substitutions_is_raw() {
        let doc = parse("= T\n:x: pass:[*a* <b>]\n\nBody.");

        assert_eq!(tree(&doc, "x"), "*a* raw(<)braw(>)");
    }

    #[test]
    fn formatted_value_inserted_by_reference_is_raw() {
        let doc = parse("= T\n:x: pass:q[*a*]\n:y: {x} & b\n\nBody.");

        assert_eq!(
            tree(&doc, "y"),
            "raw(<)strongraw(>)araw(<)/strongraw(>) &&; b"
        );
    }

    #[test]
    fn no_tree_without_a_textual_value() {
        let doc = parse("= T\n:set:\n:unset: a\n:unset!:\n:empty: {empty}\n\nBody.");

        assert!(doc.attribute_inlines("set").is_none());
        assert!(doc.attribute_inlines("unset").is_none());
        assert!(doc.attribute_inlines("missing").is_none());
        assert_eq!(tree(&doc, "empty"), "");
    }

    #[test]
    fn built_in_default_value() {
        assert_eq!(
            tree(&parse("= T\n\nBody."), "toc-title"),
            "Table of Contents"
        );
    }

    #[test]
    fn author_and_revision_lines() {
        let doc = parse(
            "= T\nJane *Q* & Co; Bob Roe <bob@example.org>\nv1.2, 2026-12-22: a & *b*\n\nBody.",
        );

        assert_eq!(tree(&doc, "author"), "Jane *Q* &&; Co");
        assert_eq!(tree(&doc, "author_2"), "Bob Roe");
        assert_eq!(tree(&doc, "firstname_2"), "Bob");
        assert_eq!(tree(&doc, "lastname_2"), "Roe");
        assert_eq!(tree(&doc, "email_2"), "bob@example.org");
        assert_eq!(tree(&doc, "revnumber"), "1.2");
        assert_eq!(tree(&doc, "revdate"), "2026-12-22");
        assert_eq!(tree(&doc, "revremark"), "a &&; *b*");
    }

    #[test]
    fn author_and_revision_entries() {
        let doc = parse(
            "= T\nJane Doe\nv1, 2020: old\n:author: pass:q[*Ann* Roe]\n:revremark: pass:q[_new_]\n\nBody.",
        );

        // The header rebuilds `author` from the name's parts, which keeps the
        // tree; the parts themselves have no formatting.
        assert_eq!(tree(&doc, "author"), "Strong(Ann) Roe");
        assert_eq!(tree(&doc, "firstname"), "Ann");
        assert_eq!(tree(&doc, "revnumber"), "1");
        assert_eq!(tree(&doc, "revremark"), "Emphasis(new)");
    }

    #[test]
    fn indexed_author_entries() {
        let doc = parse("= T\n:author_1: pass:q[*Ann* Roe]\n:author_2: Bob\n\nBody.");

        assert_eq!(tree(&doc, "author_1"), "Strong(Ann) Roe");
        assert_eq!(tree(&doc, "author_2"), "Bob");

        // `author` is derived from the text of `author_1`.
        assert_eq!(
            tree(&doc, "author"),
            "raw(<)strongraw(>)Annraw(<)/strongraw(>) Roe"
        );
    }

    #[test]
    fn value_set_through_the_api_is_taken_as_output() {
        let mut parser = Parser::default().with_intrinsic_attribute(
            "toc-title",
            "*a* &amp; <i>b</i>",
            ModificationContext::ApiOnly,
        );

        // The locked value stands, and so does its tree.
        let doc = parser.parse("= T\n:toc-title: pass:q[*b*]\n\nBody.");

        assert_eq!(
            tree(&doc, "toc-title"),
            "*a* &&; raw(<)iraw(>)braw(<)/iraw(>)"
        );
    }

    #[test]
    fn later_entry_replaces_the_tree() {
        let doc = parse(
            "= T\n:x: pass:q[*a*]\n:y: b\n:z: pass:q[*a*]\n\nBody.\n\n:x: plain\n:y: pass:q[_c_]\n:z: pass:[<strong>a</strong>]\n\nMore.",
        );

        assert_eq!(tree(&doc, "x"), "plain");
        assert_eq!(tree(&doc, "y"), "Emphasis(c)");

        // The same text, but written as output rather than as formatting.
        assert_eq!(tree(&doc, "z"), "raw(<)strongraw(>)araw(<)/strongraw(>)");
    }

    #[test]
    fn tree_is_not_used_for_a_truncated_value() {
        let mut parser = Parser::default().with_intrinsic_attribute(
            "max-attribute-value-size",
            "10",
            ModificationContext::ApiOnly,
        );
        let doc = parser.parse("= T\n:x: pass:q[*abcdef*]\n\nBody.");

        assert_eq!(tree(&doc, "x"), "raw(<)strongraw(>)ab");
    }

    #[test]
    fn entry_in_a_table_cell_stays_in_the_cell() {
        let doc =
            parse("= T\n:x: pass:q[*a*]\n\n|===\na|\n:x: b\n:y: pass:q[_c_]\n\n{y}\n|===\n\nBody.");

        assert_eq!(tree(&doc, "x"), "Strong(a)");
        assert!(doc.attribute_inlines("y").is_none());
    }

    #[test]
    fn reused_parser_keeps_no_tree() {
        let mut parser = Parser::default();
        let _ = parser.parse("= T\n:x: pass:q[*a*]\n\nBody.");
        let doc = parser.parse("= T\n:x: pass:[<strong>a</strong>]\n\nBody.");

        assert_eq!(tree(&doc, "x"), "raw(<)strongraw(>)araw(<)/strongraw(>)");
    }

    #[test]
    fn tree_outlives_the_document() {
        let inlines = {
            let doc = parse("= T\n:x: pass:q[*a*]\n\nBody.");
            doc.attribute_inlines("x").unwrap()
        };

        assert_eq!(outline(inlines.clone().inlines()), "Strong(a)");
        assert!(format!("{inlines:?}").contains("Strong"));
    }

    #[test]
    fn keeping_the_tree_has_no_side_effect() {
        // Keeping the tree must leave the entry with the effects of one
        // substitution of its value: one counter step, footnote and warning.
        let doc = parse(
            "= T\n:attribute-missing: warn\n:x: pass:a,m[{counter:n} {nope} footnote:[Note.] https://example.org[e]]\n\n{x} {counter:n} footnote:[Other.]",
        );

        assert_eq!(
            tree(&doc, "x"),
            "1 {nope} Footnote 1 Ref(https://example.org)"
        );
        assert_eq!(doc.attribute_value("n").as_str(), Some("2"));
        assert_eq!(doc.catalog().footnotes().len(), 2);

        let missing: Vec<_> = doc
            .warnings()
            .filter(|w| {
                matches!(
                    w.kind,
                    WarningKind::SkippingReferenceToMissingAttribute { .. }
                )
            })
            .map(|w| w.location.data())
            .collect();
        assert_eq!(missing, ["{nope}"]);
    }

    #[test]
    fn value_is_rendered_once() {
        #[derive(Clone, Debug, Default)]
        struct CountingHandler(Arc<AtomicUsize>);

        impl ImageFileHandler for CountingHandler {
            fn resolve_image(&self, _context: &ImageContext<'_>) -> Option<Vec<u8>> {
                self.0.fetch_add(1, Ordering::Relaxed);
                Some(vec![1, 2, 3])
            }
        }

        let handler = CountingHandler::default();
        let mut parser = Parser::default()
            .with_safe_mode(SafeMode::Safe)
            .with_image_file_handler(handler.clone());

        let _ = parser.parse("Body.\n\n:data-uri:\n:x: pass:m[image:logo.png[]]\n\nMore.");
        assert_eq!(handler.0.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn continued_value_keeps_the_tree_its_text_came_from() {
        let doc = parse("= T\n:x: pass:n[*bold* [.role]++text++ \\\nmore]\n\nBody.");
        let inlines = doc.attribute_inlines("x").unwrap();

        assert!(
            matches!(inlines.inlines(), [InlineNode::Styled(_), ..]),
            "{inlines:?}"
        );
    }

    #[test]
    fn warning_in_a_pass_macro_is_located_in_the_document() {
        for (source, location) in [
            ("Body.\n\n:x: pass:a[é {nope}]\n\nMore.", "{nope}"),
            (
                "Body.\n\n:x: pass:a[é \\\n{nope}]\n\nMore.",
                "pass:a[é \\\n{nope}]",
            ),
        ] {
            let source = format!(":attribute-missing: warn\n\n{source}");
            let doc = parse(&source);
            let warnings: Vec<_> = doc.warnings().map(|w| w.location.data()).collect();

            assert_eq!(warnings, [location]);
        }
    }

    #[test]
    fn attribute_debug_output_leaves_the_tree_out() {
        let doc = parse("Body.\n\n:x: pass:q[*a*]\n\nMore.");
        let entry = doc
            .child_blocks()
            .find_map(|block| match block {
                Block::DocumentAttribute(entry) => Some(entry),
                _ => None,
            })
            .unwrap();

        let debug = format!("{entry:?}");
        assert!(debug.starts_with("Attribute { name: "), "{debug}");
        assert!(!debug.contains("Styled"), "{debug}");
    }
}
