//! A paragraph with a block style (`[example]`, `[verse]`, `[NOTE]`, …) and
//! the blocks whose text is read like one (admonition paragraphs, quoted
//! paragraphs, delimited verse blocks): how their lines are read and which
//! substitutions their content gets.
//!
//! The expected results match the output of Asciidoctor 2.0.26.

use crate::{
    blocks::{Block, FindBlocks, IsBlock},
    content::{SubstitutionGroup, SubstitutionStep},
    tests::prelude::*,
    warnings::WarningKind,
};

/// Describes each top-level block as its resolved context, its rendered
/// content in brackets and, if it has one, its caption.
fn outline(input: &str) -> String {
    let doc = Parser::default().parse(input);
    doc.child_blocks()
        .map(|block: &Block<'_>| {
            let caption = block
                .caption()
                .map(|caption| format!(" caption={caption:?}"))
                .unwrap_or_default();

            format!(
                "{context}[{content}]{caption}",
                context = block.resolved_context(),
                content = block.rendered_content().unwrap_or_default(),
            )
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[track_caller]
fn check(input: &str, expected: &str) {
    assert_eq!(outline(input), expected, "input: {input:?}");
}

mod indented_first_line {
    use super::*;

    #[test]
    fn verse_keeps_its_indentation() {
        check(
            "[verse]\n  indented first line\n    and a deeper one\n",
            "verse[  indented first line\n    and a deeper one]",
        );
    }

    #[test]
    fn example_is_not_a_literal_paragraph() {
        check("[example]\n  x\n", "example[  x]");
    }

    #[test]
    fn other_compound_styles_are_not_literal_paragraphs() {
        check("[sidebar]\n  x\n", "sidebar[  x]");
        check("[open]\n  x\n", "open[  x]");
        check("[abstract]\n  x\n", "open[  x]");
        check("[quote]\n  x\n", "quote[  x]");
    }

    #[test]
    fn pass_is_not_a_literal_paragraph() {
        check("[pass]\n  <b>\n", "pass[  <b>]");
    }

    #[test]
    fn admonition_keeps_its_indentation() {
        check("[NOTE]\n  a\n   b\n", "admonition[  a\n   b]");
    }

    #[test]
    fn normal_style_still_shifts_to_the_left_margin() {
        check("[normal]\n  a\n   b\n", "paragraph[a\n b]");
    }

    #[test]
    fn unstyled_is_still_a_literal_paragraph() {
        // The parser reports a literal paragraph's raw context as `paragraph`
        // (with the literal style and verbatim substitutions); its content
        // loses the indentation its lines share.
        check("  a\n    b\n", "paragraph[a\n  b]");
    }

    #[test]
    fn indent_is_not_applied_to_an_unstyled_literal_paragraph() {
        // Asciidoctor applies `indent` only to a block built through
        // `build_block`; an indented literal paragraph just loses its common
        // indentation.
        check("[indent=4]\n  a\n    b\n", "paragraph[a\n  b]");
    }

    #[test]
    fn indented_styled_block_below_continuation_runs_to_blank_line() {
        let doc = crate::Parser::default().parse("* x\n+\n[example]\n  y\n* z\n");
        let example = doc
            .descendant_blocks()
            .find(|block| block.resolved_context().as_ref() == "example")
            .unwrap();
        assert_eq!(example.rendered_content(), Some("  y\n* z"));
    }
}

mod verse_paragraph {
    use super::*;

    #[test]
    fn keeps_line_comments() {
        check(
            "[verse]\nline one\n// not a comment here\nline two\n",
            "verse[line one\n// not a comment here\nline two]",
        );
    }

    #[test]
    fn is_not_ended_by_an_attribute_like_line() {
        check("[verse]\na\n[Chorus]\nb\n", "verse[a\n[Chorus]\nb]");
    }

    #[test]
    fn is_not_ended_by_a_delimiter_line() {
        check("[verse]\na\n----\nb\n", "verse[a\n----\nb]");
    }

    #[test]
    fn list_item_lookalikes_are_text() {
        check("[verse]\n* a\n- b\n", "verse[* a\n- b]");
    }

    #[test]
    fn expands_tabs() {
        let doc = Parser::default()
            .with_intrinsic_attribute("tabsize", "4", ModificationContext::Anywhere)
            .parse("[verse]\na\tb\n\n\tc\n\t\td\n");

        let contents: Vec<_> = doc
            .child_blocks()
            .map(|block| block.rendered_content().unwrap_or_default())
            .collect();

        // The indented literal paragraph below it keeps its tabs: Asciidoctor
        // expands tabs only in a block built as verbatim content.
        assert_eq!(contents, ["a   b", "c\n\td"]);
    }

    #[test]
    fn honors_indent() {
        check("[verse,indent=1]\n   a\n     b\n", "verse[ a\n   b]");
    }

    #[test]
    fn keeps_normal_substitutions() {
        check("[verse]\n*a* -> b\n", "verse[<strong>a</strong> &#8594; b]");
    }
}

mod subs_and_hardbreaks {
    use super::*;

    #[test]
    fn delimited_verse_subs() {
        check("[verse,subs=none]\n____\n*a*\n____\n", "verse[*a*]");
    }

    #[test]
    fn delimited_verse_hardbreaks() {
        check("[verse%hardbreaks]\n____\na\nb\n____\n", "verse[a<br>\nb]");
    }

    #[test]
    fn admonition_paragraph_subs() {
        check("[subs=none]\nNOTE: *a*\n", "admonition[*a*]");
    }

    #[test]
    fn admonition_paragraph_hardbreaks() {
        check("[%hardbreaks]\nNOTE: a\nb\n", "admonition[a<br>\nb]");
    }

    #[test]
    fn quoted_paragraph_subs() {
        // The attribution line keeps the normal substitutions.
        let doc = crate::Parser::default().parse("[subs=none]\n\"*a*\"\n-- *Someone*\n");
        let block = doc.child_blocks().next().unwrap();
        assert_eq!(block.rendered_content(), Some("*a*"));

        let crate::blocks::Block::Quote(quote) = block else {
            panic!("expected a quote block, got {block:?}");
        };
        assert_eq!(quote.attribution(), Some("<strong>Someone</strong>"));
    }

    #[test]
    fn quoted_paragraph_hardbreaks() {
        check("[%hardbreaks]\n\"a\nb\"\n-- X\n", "quote[a<br>\nb]");
    }
}

mod incremental_subs_on_masquerading_paragraph {
    use super::*;

    #[test]
    fn source_starts_from_verbatim() {
        check(
            ":v: 1\n\n[source,subs=\"attributes+\"]\necho {v} *x* -> y\n",
            "listing[echo 1 *x* -&gt; y]",
        );
    }

    #[test]
    fn listing_starts_from_verbatim() {
        let doc = Parser::default().parse("[listing,subs=\"+quotes\"]\n*a* -> <b>\n");
        let block = doc.child_blocks().next().unwrap();
        assert_eq!(
            block.rendered_content(),
            Some("<strong>a</strong> -&gt; &lt;b&gt;")
        );
        assert_eq!(
            block.substitution_group(),
            SubstitutionGroup::Custom(vec![
                SubstitutionStep::SpecialCharacters,
                SubstitutionStep::Quotes
            ])
        );
    }

    #[test]
    fn pass_starts_from_none() {
        check(
            "[pass,subs=\"+quotes\"]\n*a* <b>\n",
            "pass[<strong>a</strong> <b>]",
        );
    }
}

mod single_letter_subs_on_a_block {
    use super::*;

    #[test]
    fn are_invalid_names() {
        let doc = Parser::default().parse("[subs=\"q\"]\n----\n*a* <b>\n----\n");
        let block = doc.child_blocks().next().unwrap();
        assert_eq!(block.rendered_content(), Some("*a* <b>"));

        let warnings: Vec<_> = doc.warnings().map(|w| w.kind.clone()).collect();
        assert_eq!(
            warnings,
            [WarningKind::InvalidSubstitutionTypeForBlock {
                subs: "q".to_owned()
            }]
        );
    }

    #[test]
    fn group_shorthands_are_invalid_names_too() {
        let doc = Parser::default().parse("[subs=n]\n*a* {x}\n\n[subs=v]\n<b>\n");
        let contents: Vec<_> = doc
            .child_blocks()
            .map(|block| block.rendered_content().unwrap_or_default())
            .collect();
        assert_eq!(contents, ["*a* {x}", "<b>"]);
        assert_eq!(doc.warnings().count(), 2);
    }

    #[test]
    fn removing_one_is_a_quiet_no_op() {
        let doc = Parser::default().parse("[subs=\"-q\"]\n*a* <b>\n");
        let block = doc.child_blocks().next().unwrap();
        assert_eq!(
            block.rendered_content(),
            Some("<strong>a</strong> &lt;b&gt;")
        );
        assert_eq!(doc.warnings().count(), 0);
    }
}

mod source_caption {
    use super::*;

    #[test]
    fn source_paragraph_is_numbered_as_a_listing() {
        check(
            ":listing-caption: Listing\n\n.First\n[source]\nx\n\n.Second\n----\ny\n----\n",
            "listing[x] caption=\"Listing 1. \" listing[y] caption=\"Listing 2. \"",
        );
    }

    #[test]
    fn source_literal_block_is_numbered_as_a_listing() {
        check(
            ":listing-caption: Listing\n\n.T\n[source]\n....\nx\n....\n",
            "listing[x] caption=\"Listing 1. \"",
        );
    }

    #[test]
    fn explicit_caption_is_kept() {
        check(
            ":listing-caption: Listing\n\n.T\n[source,caption=\"Hi \"]\nx\n",
            "listing[x] caption=\"Hi \"",
        );
    }

    #[test]
    fn source_over_example_keeps_example_caption() {
        let doc = Parser::default().parse(".E\n[source]\n====\nx\n====\n");
        let block = doc.child_blocks().next().unwrap();
        assert_eq!(block.caption(), Some("Example 1. "));
    }
}
