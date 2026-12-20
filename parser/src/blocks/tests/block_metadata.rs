//! Block metadata (attribute lines, anchors, titles, styles and captions)
//! resolves the way Asciidoctor resolves it.

use crate::{
    blocks::{Block, IsBlock},
    tests::prelude::*,
};

/// Describes each block on a line of its own, indented by depth: its resolved
/// context, then whichever of its ID (`#`), roles (`@`), title (`.`), caption
/// (`caption=`), admonition label (`label=`), quote attribution (`--`) and
/// rendered content (`:`) it has.
fn tree(input: &str) -> String {
    fn walk(block: &Block, depth: usize, out: &mut Vec<String>) {
        let mut line = format!("{}{}", "  ".repeat(depth), block.resolved_context());

        if let Some(id) = block.id() {
            line += &format!(" #{id}");
        }
        for role in block.roles() {
            line += &format!(" @{role}");
        }
        if let Some(title) = block.title() {
            line += &format!(" .{title:?}");
        }
        if let Some(caption) = block.caption() {
            line += &format!(" caption={caption:?}");
        }
        if let Block::Admonition(admonition) = block {
            line += &format!(" label={:?}", admonition.label());
        }
        if let Block::Quote(quote) = block
            && let Some(attribution) = quote.attribution()
        {
            line += &format!(" --{attribution:?}");
        }
        if let Some(content) = block.rendered_content() {
            line += &format!(" :{content:?}");
        }

        out.push(line);

        for child in block.child_blocks() {
            walk(child, depth + 1, out);
        }
    }

    let doc = Parser::default().parse(input);
    let mut out = vec![];
    for block in doc.child_blocks() {
        walk(block, 0, &mut out);
    }
    out.join("\n")
}

fn warnings(input: &str) -> Vec<WarningKind> {
    Parser::default()
        .parse(input)
        .warnings()
        .map(|w| w.kind.clone())
        .collect()
}

mod admonition_label {
    use super::tree;

    #[test]
    fn caption_attribute_and_document_attribute() {
        // The block's `caption` attribute wins; otherwise the
        // `<type>-caption` document attribute is used, and when that is unset
        // the label is empty, as in Asciidoctor.
        assert_eq!(
            tree(
                "NOTE: a\n\n[caption=\"Heads up\"]\nNOTE: b\n\n:note-caption: Hmm\n\nNOTE: c\n\n:note-caption!:\n\nNOTE: d"
            ),
            [
                r#"admonition label="Note" :"a""#,
                r#"admonition label="Heads up" :"b""#,
                "attribute",
                r#"admonition label="Hmm" :"c""#,
                "attribute",
                r#"admonition label="" :"d""#,
            ]
            .join("\n")
        );
    }

    #[test]
    fn caption_attribute_on_a_delimited_admonition() {
        assert_eq!(
            tree("[TIP,caption=Psst]\n====\nx\n===="),
            "admonition label=\"Psst\"\n  paragraph :\"x\""
        );
    }
}

mod paragraph_forms_under_a_style {
    use super::tree;

    #[test]
    fn normal_or_unknown_style_keeps_the_admonition_paragraph() {
        assert_eq!(
            tree("[normal]\nNOTE: a\n\n[foo]\nNOTE: b"),
            "admonition label=\"Note\" :\"a\"\nadmonition label=\"Note\" :\"b\""
        );
    }

    #[test]
    fn a_paragraph_style_overrides_the_admonition_paragraph() {
        assert_eq!(tree("[sidebar]\nNOTE: a"), "sidebar :\"NOTE: a\"");
    }

    #[test]
    fn normal_or_unknown_style_keeps_the_quote_forms() {
        assert_eq!(
            tree("[normal]\n> a\n\n[foo]\n\"A\"\n-- B"),
            "quote\n  paragraph :\"a\"\nquote --\"B\" :\"A\""
        );
    }

    #[test]
    fn a_paragraph_style_overrides_the_markdown_quote() {
        assert_eq!(tree("[sidebar]\n> a"), "sidebar :\"&gt; a\"");
    }
}

mod style_over_a_non_paragraph_block {
    use super::tree;

    #[test]
    fn admonition_or_quote_style_does_not_turn_the_block_into_a_paragraph() {
        for (input, expected) in [
            ("[NOTE]\n* a", "list\n  list_item\n    paragraph :\"a\""),
            ("[NOTE]\n. a", "list\n  list_item\n    paragraph :\"a\""),
            ("[NOTE]\nimage::x.png[]", "image"),
            ("[quote]\n'''", "thematic_break"),
            ("[quote]\n-  -  -", "thematic_break"),
            ("[NOTE]\n<<<", "page_break"),
            ("[NOTE]\ntoc::[]", "toc"),
        ] {
            assert_eq!(tree(input), expected, "input: {input:?}");
        }
    }

    #[test]
    fn verse_style_still_applies() {
        assert_eq!(tree("[verse]\n* a"), "verse :\"* a\"");
    }
}

mod markdown_quote {
    use super::tree;

    #[test]
    fn marker_needs_a_space() {
        assert_eq!(tree(">a"), "paragraph :\"&gt;a\"");
        assert_eq!(
            tree("> a\n>\n> b"),
            "quote\n  paragraph :\"a\"\n  paragraph :\"b\""
        );
    }

    #[test]
    fn comment_line_is_dropped() {
        // The comment line between the quoted lines is not quoted text, and
        // it doesn't stop the attribution line from being recognized.
        assert_eq!(
            tree("> x\n// c\n> -- Who"),
            "quote --\"Who\"\n  paragraph :\"x\""
        );
    }
}

mod attribute_line {
    use super::tree;

    #[test]
    fn shorthand_applies_to_a_quoted_style() {
        assert_eq!(tree("[\"quote.r#i\"]\nA"), "quote #i @r :\"A\"");
    }

    #[test]
    fn no_shorthand_in_a_style_with_a_space() {
        assert_eq!(tree("[.a b]\nB"), "paragraph :\"B\"");
    }

    #[test]
    fn named_roles_come_before_shorthand_roles() {
        assert_eq!(tree("[.x,role=y]\nC"), "paragraph @y @x :\"C\"");
    }

    #[test]
    fn last_shorthand_id_wins() {
        assert_eq!(tree("[#a#b]\nD"), "paragraph #b :\"D\"");
    }
}

mod several_metadata_lines {
    use super::tree;
    use crate::tests::prelude::*;

    #[test]
    fn last_id_wins() {
        assert_eq!(tree("[#p]\n[id=q]\nH"), "paragraph #q :\"H\"");
        assert_eq!(tree("[id=q]\n[#p]\nH"), "paragraph #p :\"H\"");
        assert_eq!(tree("[[x]]\n[#p]\nH"), "paragraph #p :\"H\"");
        assert_eq!(tree("[#p]\n[[x]]\nH"), "paragraph #x :\"H\"");
    }

    #[test]
    fn last_id_wins_on_a_section() {
        // A section chooses, registers and reports the same ID as any other
        // block: the last metadata line's.
        for (input, id, unresolved) in [
            ("[#old]\n[[new]]\n== H\n\n<<new>> <<old>>", "new", "old"),
            ("[[new]]\n[#old]\n== H\n\n<<new>> <<old>>", "old", "new"),
            ("[[old]]\n[id=new]\n== H\n\n<<new>> <<old>>", "new", "old"),
        ] {
            let doc = Parser::default().parse(input);
            let section = doc.child_blocks().next().unwrap();
            assert_eq!(section.id(), Some(id), "input: {input:?}");

            let xrefs = section.child_blocks().next().unwrap();
            assert_eq!(
                xrefs.rendered_content(),
                Some(if id == "new" {
                    "<a href=\"#new\">H</a> <a href=\"#old\">[old]</a>"
                } else {
                    "<a href=\"#new\">[new]</a> <a href=\"#old\">H</a>"
                }),
                "input: {input:?}"
            );

            assert!(
                doc.warnings().any(|w| matches!(
                    &w.kind,
                    WarningKind::PossibleInvalidReference { target } if target == unresolved
                )),
                "input: {input:?}"
            );
        }
    }

    #[test]
    fn later_anchor_keeps_the_earlier_reftext() {
        let doc = Parser::default().parse("[[x,Ref]]\n[[y]]\nE\n\n<<y>>");
        let blocks: Vec<_> = doc.child_blocks().collect();
        assert_eq!(blocks[0].id(), Some("y"));
        assert_eq!(blocks[1].rendered_content(), Some("<a href=\"#y\">Ref</a>"));
    }

    #[test]
    fn last_title_wins() {
        assert_eq!(tree(".A\n[title=B]\nF"), "paragraph .\"B\" :\"F\"");
        assert_eq!(tree("[title=B]\n.A\nG"), "paragraph .\"A\" :\"G\"");
    }

    #[test]
    fn blank_lines_between_metadata_lines() {
        assert_eq!(
            tree("[.r]\n\n.T\n\n[#i]\npara"),
            "paragraph #i @r .\"T\" :\"para\""
        );
    }

    #[test]
    fn blank_line_between_metadata_lines_in_a_list_continuation() {
        assert_eq!(
            tree("* a\n+\n[.r]\n\n.T\nb"),
            "list\n  list_item\n    paragraph :\"a\"\n    paragraph @r .\"T\" :\"b\""
        );
    }

    #[test]
    fn two_blank_lines_end_a_list_continuation() {
        assert_eq!(
            tree("* a\n+\n[.r]\n\n\nb"),
            "list\n  list_item\n    paragraph :\"a\"\nparagraph :\"b\""
        );
    }
}

mod media_macro_attributes {
    use super::tree;

    #[test]
    fn macro_attributes_win_over_block_metadata() {
        assert_eq!(
            tree(
                ".Outer\nimage::x.png[title=Inner,id=m,reftext=R,caption=\"Fig A. \"]\n\nimage::y.png[title=Two]\n\n<<m>>"
            ),
            [
                r#"image #m ."Inner" caption="Fig A. ""#,
                r#"image ."Two" caption="Figure 1. ""#,
                r##"paragraph :"<a href=\"#m\">R</a>""##,
            ]
            .join("\n")
        );
    }
}

mod style_on_a_delimited_block {
    use super::{tree, warnings};
    use crate::warnings::WarningKind;

    #[test]
    fn style_the_delimiter_does_not_accept_is_ignored() {
        for (input, expected) in [
            ("[quote]\n----\nx\n----", "listing :\"x\""),
            (
                ".T\n[sidebar]\n====\nx\n====",
                "example .\"T\" caption=\"Example 1. \"\n  paragraph :\"x\"",
            ),
            ("[source]\n++++\nx\n++++", "pass :\"x\""),
            ("[sidebar]\n____\nx\n____", "quote\n  paragraph :\"x\""),
        ] {
            assert_eq!(tree(input), expected, "input: {input:?}");
            assert!(
                matches!(
                    warnings(input).as_slice(),
                    [WarningKind::UnknownBlockStyle { .. }]
                ),
                "input: {input:?}"
            );
        }
    }

    #[test]
    fn style_the_delimiter_accepts_applies() {
        let input = ".U\n[example]\n--\nx\n--";
        assert_eq!(
            tree(input),
            "example .\"U\" caption=\"Example 1. \"\n  paragraph :\"x\""
        );
        assert!(warnings(input).is_empty());
    }
}

mod several_attribute_lines_with_ids {
    use super::tree;

    #[test]
    fn named_id_replaces_an_earlier_shorthand_id() {
        for (input, expected) in [
            // The later line's own shorthand ID wins over its `id=`.
            ("[#p]\n[#r,id=q]\nA", "paragraph #r :\"A\""),
            // An earlier line without a shorthand ID keeps its roles.
            ("[.a]\n[id=q]\nB", "paragraph #q @a :\"B\""),
            ("[#p]\n[#p2]\n[id=q]\nC", "paragraph #q :\"C\""),
            ("[id=x]\n[id=q]\nD", "paragraph #q :\"D\""),
        ] {
            assert_eq!(tree(input), expected, "input: {input:?}");
        }
    }
}

mod metadata_at_the_end_of_a_list_item {
    use super::tree;
    use crate::tests::prelude::*;

    #[test]
    fn a_dropped_comment_registers_no_id() {
        // The anchor above a comment that ends the list item decorates nothing,
        // so a cross reference to it finds no target, as in Asciidoctor.
        let doc = Parser::default().parse("<<ghost>>\n\n* a\n+\n[[ghost,Ref]]\n// c");
        let xref = doc.child_blocks().next().unwrap();
        assert_eq!(
            xref.rendered_content(),
            Some("<a href=\"#ghost\">[ghost]</a>")
        );

        // A later block may take the ID without a duplicate-ID warning. The
        // blank line below the comment ends the item, so that block, and the
        // anchor above it, are not read into it.
        let input = "<<ghost>>\n\n* a\n+\n[[ghost,Ref]]\n// c\n\n[[ghost]]\nP";
        assert_eq!(
            tree(input),
            "paragraph :\"<a href=\\\"#ghost\\\">[ghost]</a>\"\nlist\n  list_item\n    paragraph :\"a\"\nparagraph #ghost :\"P\""
        );
        assert!(super::warnings(input).is_empty());
    }

    #[test]
    fn metadata_above_a_comment_reaches_a_paragraph_directly_below() {
        // With paragraph text directly below the comment, the metadata above
        // it (and any below it) decorates that paragraph, as in Asciidoctor.
        assert_eq!(
            tree("* a\n+\n[[g]]\n// c\n[.r]\nP\n\n<<g>>"),
            "list\n  list_item\n    paragraph :\"a\"\n    paragraph #g @r :\"P\"\nparagraph :\"<a href=\\\"#g\\\">[g]</a>\""
        );
    }

    #[test]
    fn dropped_before_an_item_of_an_enclosing_list() {
        assert_eq!(
            tree("* a\n** b\n+\n[.r]\n* c"),
            "list\n  list_item\n    paragraph :\"a\"\n    list\n      list_item\n        paragraph :\"b\"\n  list_item\n    paragraph :\"c\""
        );
    }

    #[test]
    fn dropped_before_a_blank_line_and_a_peer_item() {
        assert_eq!(
            tree("* a\n[.r]\n\n* b"),
            "list\n  list_item\n    paragraph :\"a\"\n  list_item\n    paragraph :\"b\""
        );
        assert_eq!(
            tree("* a\n** b\n[.r]\n\n* c"),
            "list\n  list_item\n    paragraph :\"a\"\n    list\n      list_item\n        paragraph :\"b\"\n  list_item\n    paragraph :\"c\""
        );
    }

    #[test]
    fn dropped_below_a_comment_at_the_end() {
        assert_eq!(
            tree("* a\n+\n.Ti\n// c\n[.r]"),
            "list\n  list_item\n    paragraph :\"a\""
        );
    }
}
