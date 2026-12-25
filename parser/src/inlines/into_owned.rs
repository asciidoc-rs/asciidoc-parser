use crate::{
    Span,
    inlines::{
        Anchor, Callout, CalloutGuard, CharRef, Footnote, Image, IndexTerm, InlineNode, Ref, Stem,
        Styled, Ui, UiKind,
    },
    strings::CowStr,
};

impl InlineNode<'_> {
    /// Rebuilds this node, and everything below it, with no borrow left, so it
    /// can outlive the text it was parsed from.
    ///
    /// A [`Span`] cannot own its text, so every node (and every attribute list)
    /// is relocated to `source`, a coarse location that the caller supplies, as
    /// [`Attrlist::into_owned`](crate::attributes::Attrlist::into_owned) does.
    /// Nothing else about the node changes, and no location is rendered, so it
    /// renders as it did.
    ///
    /// The conversion names every field, so that one added later cannot be
    /// forgotten here.
    pub(crate) fn into_owned<'dst>(self, source: Span<'dst>) -> InlineNode<'dst> {
        match self {
            Self::Text { value, location: _ } => InlineNode::Text {
                value: value.into_owned(),
                location: source,
            },

            Self::CharRef { value, location: _ } => InlineNode::CharRef {
                value: match value {
                    CharRef::Special(c) => CharRef::Special(c),
                    CharRef::Replacement(value) => CharRef::Replacement(value),
                    CharRef::Entity(entity) => CharRef::Entity(entity.into_owned()),
                },
                location: source,
            },

            Self::Raw {
                value,
                form,
                origin,
                location: _,
            } => InlineNode::Raw {
                value: value.into_owned(),
                form,
                origin,
                location: source,
            },

            Self::Styled(styled) => {
                let Styled {
                    variant,
                    form,
                    id,
                    roles,
                    attrs,
                    children,
                    passthrough,
                    location: _,
                } = *styled;

                InlineNode::Styled(Box::new(Styled {
                    variant,
                    form,
                    id: id.map(CowStr::into_owned),
                    roles: owned_strings(roles),
                    attrs: attrs.into_owned(source),
                    children: owned_nodes(children, source),
                    passthrough,
                    location: source,
                }))
            }

            Self::Ref(reference) => {
                let Ref {
                    variant,
                    target,
                    children,
                    roles,
                    window,
                    nofollow,
                    noopener,
                    resolved,
                    derived,
                    xrefstyle,
                    attrs,
                    link_form,
                    location: _,
                } = *reference;

                InlineNode::Ref(Box::new(Ref {
                    variant,
                    target: target.into_owned(),
                    children: owned_nodes(children, source),
                    roles: owned_strings(roles),
                    window: window.map(CowStr::into_owned),
                    nofollow,
                    noopener,
                    resolved,
                    derived,
                    xrefstyle,
                    attrs: attrs.into_owned(source),
                    link_form,
                    location: source,
                }))
            }

            Self::Image(image) => {
                let Image {
                    is_icon,
                    target,
                    restored_target_ranges,
                    alt,
                    width,
                    height,
                    attrs,
                    location: _,
                } = *image;

                InlineNode::Image(Box::new(Image {
                    is_icon,
                    target: target.into_owned(),
                    restored_target_ranges,
                    alt: alt.map(CowStr::into_owned),
                    width: width.map(CowStr::into_owned),
                    height: height.map(CowStr::into_owned),
                    attrs: attrs.into_owned(source),
                    location: source,
                }))
            }

            Self::Footnote(footnote) => {
                let Footnote {
                    id,
                    number,
                    is_reference,
                    children,
                    location: _,
                } = *footnote;

                InlineNode::Footnote(Box::new(Footnote {
                    id: id.map(CowStr::into_owned),
                    number: number.map(CowStr::into_owned),
                    is_reference,
                    children: owned_nodes(children, source),
                    location: source,
                }))
            }

            Self::Anchor(anchor) => {
                let Anchor {
                    id,
                    reftext,
                    is_bibliography,
                    location: _,
                } = *anchor;

                InlineNode::Anchor(Box::new(Anchor {
                    id: id.into_owned(),
                    reftext: reftext.map(|reftext| owned_nodes(reftext, source)),
                    is_bibliography,
                    location: source,
                }))
            }

            Self::Ui(ui) => {
                let Ui { kind, location: _ } = *ui;

                InlineNode::Ui(Box::new(Ui {
                    kind: match kind {
                        UiKind::Keyboard(keys) => UiKind::Keyboard(owned_strings(keys)),
                        UiKind::Button(label) => UiKind::Button(label.into_owned()),
                        UiKind::Menu {
                            menu,
                            submenus,
                            item,
                        } => UiKind::Menu {
                            menu: menu.into_owned(),
                            submenus: owned_strings(submenus),
                            item: item.map(CowStr::into_owned),
                        },
                    },
                    location: source,
                }))
            }

            Self::IndexTerm(index_term) => {
                let IndexTerm {
                    terms,
                    children,
                    visible,
                    location: _,
                } = *index_term;

                InlineNode::IndexTerm(Box::new(IndexTerm {
                    terms: owned_strings(terms),
                    children: owned_nodes(children, source),
                    visible,
                    location: source,
                }))
            }

            Self::Callout(callout) => {
                let Callout {
                    number,
                    guard,
                    location: _,
                } = *callout;

                InlineNode::Callout(Box::new(Callout {
                    number: number.into_owned(),
                    guard: match guard {
                        CalloutGuard::LineComment(prefix) => {
                            CalloutGuard::LineComment(prefix.into_owned())
                        }
                        CalloutGuard::Xml => CalloutGuard::Xml,
                    },
                    location: source,
                }))
            }

            Self::Stem(stem) => {
                let Stem {
                    notation,
                    value,
                    subs,
                    source_text,
                    children,
                    location: _,
                } = *stem;

                InlineNode::Stem(Box::new(Stem {
                    notation,
                    value: value.into_owned(),
                    subs,
                    source_text,
                    children: owned_nodes(children, source),
                    location: source,
                }))
            }

            Self::LineBreak { location: _ } => InlineNode::LineBreak { location: source },
        }
    }
}

/// [`InlineNode::into_owned`] for each of `nodes`.
pub(crate) fn owned_nodes<'dst>(
    nodes: Vec<InlineNode<'_>>,
    source: Span<'dst>,
) -> Vec<InlineNode<'dst>> {
    nodes
        .into_iter()
        .map(|node| node.into_owned(source))
        .collect()
}

fn owned_strings<'dst>(strings: Vec<CowStr<'_>>) -> Vec<CowStr<'dst>> {
    strings.into_iter().map(CowStr::into_owned).collect()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use pretty_assertions_sorted::assert_eq;

    use super::owned_nodes;
    use crate::{Span, blocks::FindBlocks, parser::HtmlInlineRenderer, tests::prelude::*};

    /// Checks that an owned copy of the tree of the first block in `source` is
    /// relocated and renders the same.
    #[track_caller]
    fn check(source: &str) {
        let doc = Parser::default().parse(source);
        let content = doc.child_blocks().next().unwrap().content().unwrap();
        assert!(!content.inlines().is_empty(), "{source}");

        let elsewhere = Span::new("elsewhere");
        let owned = owned_nodes(content.inlines().to_vec(), elsewhere);
        assert!(
            owned.iter().all(|node| node.span() == elsewhere),
            "{source}"
        );

        let context = Parser::default()
            .with_intrinsic_attribute("experimental", "", ModificationContext::Anywhere)
            .render_context();

        let fold = |nodes| {
            crate::content::inline_builder::fold_html(nodes, &HtmlInlineRenderer::new(), &context)
        };

        assert_eq!(fold(&owned), fold(content.inlines()), "{source}");
    }

    #[test]
    fn an_owned_copy_renders_the_same() {
        for source in [
            "plain & (C) &copy; text",
            "+++<u>+++ raw +++</u>+++ ++a & b++ pass:q[*x*]",
            "[#i.r]#mark# *strong _nested_* [.a.b]`code` \"`q`\"",
            "<<t,text>> xref:t[*x*,window=_blank,role=r] <<t>>",
            "https://example.org[*x* y,role=r,window=_blank] a@example.org",
            "image:a.png[Alt,10,20,role=r,link=x] icon:tag[]",
            "a footnote:n[some *text* <<t>>] footnote:n[]",
            "[[i]]a [[j,some *text*]]b",
            ":experimental:\n\nkbd:[Ctrl+A] btn:[OK] menu:File[Save > As] menu:Edit[]",
            "((shown *term*)) (((a,b,c)))",
            "stem:[x < y] latexmath:[z] stem:q[*w*]",
            "one +\ntwo",
            "----\na // <1>\n----\n<1> x",
            "[,xml]\n----\n<a/><!--1-->\n----\n<1> x",
        ] {
            check(source);
        }
    }
}
