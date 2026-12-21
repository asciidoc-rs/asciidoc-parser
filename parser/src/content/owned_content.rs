use self_cell::self_cell;

use crate::{
    Parser, Span,
    content::{Content, SubstitutionGroup},
    inlines::InlineNode,
    strings::CowStr,
};

self_cell! {
    /// A [`Content`] that owns the text it was parsed from.
    ///
    /// Some inline text is not a contiguous slice of the document source, so a
    /// `Content<'src>` cannot hold it: a single-quoted block attribute value,
    /// for example, has its escaped quotes (`\'`) removed before its
    /// substitutions run. This keeps that text alongside the `Content` (and the
    /// inline tree) that borrows it, so the tree outlives the parse step that
    /// built it.
    ///
    /// The [`Span`]s in the tree locate text within the owned string, not
    /// within the document.
    pub(crate) struct OwnedContent {
        owner: String,

        #[covariant]
        dependent: Content,
    }

    impl {Debug, Eq, Hash, PartialEq}
}

impl OwnedContent {
    /// Builds the content of `text` with the [normal substitution group]
    /// applied.
    ///
    /// The content registers none of its inline ids, as
    /// [`apply_without_ids`](SubstitutionGroup::apply_without_ids) describes:
    /// the text is a single-quoted block attribute value, which Asciidoctor
    /// converts (`AttributeList#parse_attribute`) and never scans for an
    /// anchor.
    ///
    /// [normal substitution group]: SubstitutionGroup::Normal
    pub(crate) fn substituted(text: String, parser: &Parser) -> Self {
        Self::new(text, |text| {
            let mut content = Content::from_span(Span::new(text));
            SubstitutionGroup::Normal.apply_without_ids(&mut content, parser, None);
            content
        })
    }

    /// Builds the content of `text` taken literally, with no substitutions:
    /// its rendered form is `text` itself and its inline tree is a single
    /// [`Text`](InlineNode::Text) node holding it (or no node at all when
    /// `text` is empty).
    pub(crate) fn literal(text: String) -> Self {
        Self::new(text, |text| {
            let span = Span::new(text);
            let mut content = Content::from_span(span);

            if !text.is_empty() {
                content.set_inlines(vec![InlineNode::Text {
                    value: CowStr::from(text.as_str()),
                    location: span,
                }]);
            }

            content
        })
    }

    /// Returns the content, borrowing the owned text.
    pub(crate) fn content(&self) -> &Content<'_> {
        self.borrow_dependent()
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::panic)]

    use crate::{Parser, content::OwnedContent, inlines::InlineNode};

    #[test]
    fn substituted_keeps_the_tree() {
        let owned = OwnedContent::substituted("*bold* & more".to_string(), &Parser::default());
        let content = owned.content();

        assert_eq!(content.rendered_str(), "<strong>bold</strong> &amp; more");

        match content.inlines().first() {
            Some(InlineNode::Styled(_)) => {}
            other => panic!("expected a styled node first, got {other:?}"),
        }
    }

    #[test]
    fn literal_is_one_text_node() {
        let owned = OwnedContent::literal("*Tom* & Jerry".to_string());
        let content = owned.content();

        assert_eq!(content.rendered_str(), "*Tom* & Jerry");

        match content.inlines() {
            [InlineNode::Text { value, location }] => {
                assert_eq!(value.as_ref(), "*Tom* & Jerry");
                assert_eq!(location.data(), "*Tom* & Jerry");
            }
            other => panic!("expected a single text node, got {other:?}"),
        }
    }

    #[test]
    fn empty_literal_has_no_nodes() {
        let owned = OwnedContent::literal(String::new());
        assert!(owned.content().inlines().is_empty());
        assert_eq!(owned.content().rendered_str(), "");
    }
}
