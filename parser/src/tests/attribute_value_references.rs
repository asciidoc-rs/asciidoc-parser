//! How an attribute entry's value is stored, and what a reference to it
//! renders as, end to end through a parsed document.
//!
//! The model is Asciidoctor's: the value is stored with the header
//! substitutions applied (special characters, then attribute references), so
//! a `<` is stored as `&lt;`. A reference splices that escaped text in, and
//! the substitutions that run after attribute references (replacements,
//! macros, post replacements) act on it exactly as they act on the same text
//! typed in place, since their patterns are written against the escaped forms.
//! Nothing else in the value is interpreted when it is stored.
//!
//! Every expected output here was checked against Asciidoctor 2.0.26.

use crate::{
    Document, Parser,
    blocks::{Block, FindBlocks, IsBlock, SectionBlock, TableCellContent},
    document::InterpretedValue,
};

/// The rendered content of every paragraph-like block in `doc`, in document
/// order.
fn rendered(doc: &Document) -> Vec<&str> {
    doc.descendant_blocks()
        .filter_map(|block| block.rendered_content())
        .collect()
}

fn first_section(doc: &Document) -> &SectionBlock<'_> {
    doc.descendant_blocks()
        .find_map(|block| match block {
            Block::Section(section) => Some(section),
            _ => None,
        })
        .expect("expected a section")
}

mod character_references_in_a_value {
    //! #1629: a character or entity reference in a value is stored escaped
    //! (`&amp;#8211;`) and restored by the replacements step where the value
    //! is referenced, as one typed in place is.

    use super::*;

    #[test]
    fn a_numeric_reference_renders_as_the_reference() {
        let doc = Parser::default().parse(":endash: &#8211;\n\n1{endash}5");

        assert_eq!(
            doc.attribute_value("endash"),
            InterpretedValue::Value("&amp;#8211;".to_string())
        );
        assert_eq!(rendered(&doc), ["1&#8211;5"]);
    }

    #[test]
    fn hex_and_named_references_render_as_the_references() {
        let doc = Parser::default()
            .parse(":em: &#x2014;\n:c: &copy;\n:nbsp2: &#160;&#160;\n\n{em}{c}{nbsp2}x");

        assert_eq!(rendered(&doc), ["&#x2014;&copy;&#160;&#160;x"]);
    }

    #[test]
    fn a_reference_in_a_table_cell_and_block_title() {
        let doc = Parser::default().parse(
            ":c: &copy;\n:endash: &#8211;\n\n.Range 1{endash}5\n|===\n|{c} 0{endash}5\n|===",
        );

        let Some(Block::Table(table)) = doc
            .descendant_blocks()
            .find(|block| matches!(block, Block::Table(_)))
        else {
            panic!("expected a table");
        };

        assert_eq!(table.title(), Some("Range 1&#8211;5"));

        let cell = &table.body_rows()[0].cells()[0];
        let TableCellContent::Simple(content) = cell.content() else {
            panic!("expected a simple cell: {cell:?}");
        };

        assert_eq!(content.rendered(), "&copy; 0&#8211;5");
    }

    #[test]
    fn a_reference_in_a_section_title_and_its_generated_id() {
        let doc = Parser::default().parse(":endash: &#8211;\n\n== Section 1{endash}5");
        let section = super::first_section(&doc);

        assert_eq!(section.section_title(), "Section 1&#8211;5");
        assert_eq!(section.id(), Some("_section_15"));
    }

    #[test]
    fn an_escaped_special_that_is_not_a_reference_stays_escaped() {
        let doc = Parser::default().parse(":v: a & b < c > d &amp; e\n\n{v}");

        assert_eq!(
            doc.attribute_value("v"),
            InterpretedValue::Value("a &amp; b &lt; c &gt; d &amp;amp; e".to_string())
        );
        assert_eq!(rendered(&doc), ["a &amp; b &lt; c &gt; d &amp; e"]);
    }

    #[test]
    fn a_value_stored_without_escaping_is_emitted_verbatim() {
        // `pass:[…]` around the whole value stores it untouched, so its `<b>`
        // is markup and its own `&copy;` a reference already.
        let doc = Parser::default().parse(":v: pass:[<b>x</b> &copy;]\n\n{v}");

        assert_eq!(rendered(&doc), ["<b>x</b> &copy;"]);
    }
}

mod markup_written_against_escaped_characters {
    //! #1666: replacements and macros whose patterns contain `<`, `>` or `&`
    //! match a referenced value's escaped characters.

    use super::*;

    #[test]
    fn an_arrow_a_cross_reference_and_an_angle_bracketed_url() {
        let doc = Parser::default().parse(
            ":nav: File -> Open\n:intro: <<intro,Introduction>>\n:home: <https://x.y>\n\n[#intro]\n== Intro\n\n{nav}; see {intro}; {home}.",
        );

        assert_eq!(
            rendered(&doc),
            [
                r##"File &#8594; Open; see <a href="#intro">Introduction</a>; <a href="https://x.y" class="bare">https://x.y</a>."##
            ]
        );
    }

    #[test]
    fn an_arrow_split_across_a_value_and_the_text_around_it() {
        let doc = Parser::default().parse(":dash: -\n:right: >\n\nA {dash}> B, C -{right} D");

        assert_eq!(rendered(&doc), ["A &#8594; B, C &#8594; D"]);
    }

    #[test]
    fn a_subs_list_that_escapes_after_expanding_escapes_the_value_again() {
        // `attributes` ahead of `specialcharacters` splices the stored text
        // as ordinary text, and the later escaping step escapes its `&`.
        let doc = Parser::default()
            .parse(":endash: &#8211;\n\n[subs=\"attributes,specialcharacters\"]\n{endash}");

        assert_eq!(rendered(&doc), ["&amp;amp;#8211;"]);
    }
}

mod passthroughs_in_a_value {
    //! #1661: only a value that is wholly a `pass:` macro is special; any other
    //! passthrough or STEM syntax in a value is stored as typed.

    use super::*;

    #[test]
    fn plus_signs_are_kept() {
        let doc = Parser::default().parse(":langs: C++ and C++11\n\nWe support {langs}.");

        assert_eq!(
            doc.attribute_value("langs"),
            InterpretedValue::Value("C++ and C++11".to_string())
        );
        assert_eq!(rendered(&doc), ["We support C++ and C++11."]);
    }

    #[test]
    fn a_triple_plus_passthrough_stays_literal() {
        let doc = Parser::default().parse(":raw: +++<br>+++\n\na{raw}b");

        assert_eq!(rendered(&doc), ["a+++&lt;br&gt;+++b"]);
    }

    #[test]
    fn an_inner_pass_macro_and_a_stem_macro_stay_literal() {
        let doc = Parser::default().parse(":v: x pass:[*b*] stem:[a]\n\n{v}");

        assert_eq!(
            doc.attribute_value("v"),
            InterpretedValue::Value("x pass:[*b*] stem:[a]".to_string())
        );
    }

    #[test]
    fn the_revision_remark() {
        let doc = Parser::default()
            .parse("= Title\nAuthor Name\nv1.0, 2020-01-01: Covers C++ and C++11\n\n{revremark}");

        assert_eq!(rendered(&doc), ["Covers C++ and C++11"]);
    }
}

mod counters_and_references_in_one_block {
    //! #1667, and item 11 of #1669.

    use super::*;

    #[test]
    fn a_reference_after_a_counter_reads_the_value_it_reached() {
        let doc = Parser::default()
            .parse("Step {counter:s}: do it (step {s}).\nStep {counter:s}: again (step {s}).");

        assert_eq!(
            rendered(&doc),
            ["Step 1: do it (step 1).\nStep 2: again (step 2)."]
        );
    }

    #[test]
    fn a_counter_named_after_an_empty_attribute_starts_anew() {
        // The attribute reads as its default, but it holds no value to advance.
        for (input, expected) in [
            (":docinfo:\n\n{counter:docinfo:shared}", "shared"),
            (":toc-class:\n\n{counter:toc-class}", "1"),
            (":toc-class: b\n\n{counter:toc-class}", "c"),
        ] {
            let doc = Parser::default().parse(input);
            assert_eq!(
                crate::tests::prelude::rendered_paragraphs(&doc),
                [expected],
                "{input}"
            );
        }
    }

    #[test]
    fn a_reference_ahead_of_the_first_counter_is_missing() {
        let doc = Parser::default().parse("before {n}, then {counter:n}");

        assert_eq!(rendered(&doc), ["before {n}, then 1"]);
    }

    #[test]
    fn a_reference_ahead_of_a_counter_reads_the_earlier_value() {
        let doc = Parser::default().parse(":n: 4\n\n{n} {counter:n} {n} {counter2:n} {n}");

        assert_eq!(rendered(&doc), ["4 5 5  6"]);
    }

    #[test]
    fn a_reference_inside_a_span_ahead_of_a_counter() {
        let doc = Parser::default().parse(":n: 4\n\n*{n}* {counter:n} _{n}_");

        assert_eq!(rendered(&doc), ["<strong>4</strong> 5 <em>5</em>"]);
    }

    #[test]
    fn a_long_value_ahead_of_a_counter() {
        // A value too long for the scan to keep is looked up again when it is
        // spliced, and that lookup must read the same snapshot.
        let long = "9".repeat(100);
        let doc = Parser::default().parse(&format!(":n: {long}\n\n{{n}} {{counter2:n}}"));

        assert_eq!(rendered(&doc), [format!("{long} ")]);
    }

    #[test]
    fn a_reference_ahead_of_the_first_counter_is_dropped_under_drop_line() {
        let doc = Parser::default()
            .parse(":attribute-missing: drop-line\n\nkept\nbefore {n}, then {counter:n}\n{n}");

        assert_eq!(rendered(&doc), ["kept\n1"]);
    }

    #[test]
    fn an_empty_seed_starts_the_counter_empty() {
        let doc = Parser::default().parse("x[{counter:e:}]\n\ny [{e}] [{counter:e}]");

        assert_eq!(rendered(&doc), ["x[]", "y [] [1]"]);
    }

    #[test]
    fn a_removed_comment_line_between_references_and_counters() {
        // Removing a comment line joins the paragraph's remaining lines into
        // one synthesized text, whose every offset maps back to the same coarse
        // source position. Each reference and directive in it must still be
        // told apart, or all of them read the same recorded value.
        let doc = Parser::default().parse(":n: 4\n\n{n}\n// removed comment\n{counter2:n} {n}");
        assert_eq!(rendered(&doc), ["4\n 5"]);

        let doc = Parser::default().parse("{counter:a}\n// c\n{counter:a}");
        assert_eq!(rendered(&doc), ["1\n2"]);

        let doc = Parser::default().parse("{counter:a}\n// c\n*{counter:a}* {counter:a}");
        assert_eq!(rendered(&doc), ["1\n<strong>2</strong> 3"]);

        let doc = Parser::default().parse(":n: 4\n\n{n}\n// c\n*{counter2:n} {n}*");
        assert_eq!(rendered(&doc), ["4\n<strong> 5</strong>"]);
    }

    #[test]
    fn an_empty_counter_empties_its_line_under_drop() {
        let doc = Parser::default()
            .parse(":attribute-missing: drop\n\nkept\n{missing}{counter:e:}\nalso");

        assert_eq!(rendered(&doc), ["kept\nalso"]);
    }
}

mod doctitle {
    //! Item 1 of #1669: the `doctitle` attribute holds the title with only the
    //! header substitutions applied.

    use super::*;

    #[test]
    fn keeps_formatting_marks_as_typed() {
        let doc = Parser::default().parse("= Doc *Title* `code` & <x>\n\n{doctitle}");

        assert_eq!(
            doc.attribute_value("doctitle"),
            InterpretedValue::Value("Doc *Title* `code` &amp; &lt;x&gt;".to_string())
        );
        assert_eq!(rendered(&doc), ["Doc *Title* `code` &amp; &lt;x&gt;"]);

        // The document title itself is fully substituted.
        assert_eq!(
            doc.header().title(),
            Some("Doc <strong>Title</strong> <code>code</code> &amp; &lt;x&gt;")
        );
    }

    #[test]
    fn a_reference_to_the_whole_document_still_shows_the_converted_title() {
        // Not the attribute's `Doc *Title*`: the title as converted, markup
        // and all, as in Asciidoctor.
        let doc = Parser::default().parse("= Doc *Title*\n\n<<#>>");

        assert_eq!(
            rendered(&doc),
            [r##"<a href="#">Doc <strong>Title</strong></a>"##]
        );
    }

    #[test]
    fn a_doctitle_entry_overriding_the_title_is_shown_as_it_stands() {
        let doc = Parser::default().parse("= Doc *Title*\n:doctitle: Other\n\n<<#>> {doctitle}");

        assert_eq!(rendered(&doc), [r##"<a href="#">Other</a> Other"##]);
    }

    #[test]
    fn a_counter_in_the_title_advances_for_the_attribute_and_the_title() {
        let doc = Parser::default().parse("= Doc {counter:n}\n\n{n} {doctitle}");

        assert_eq!(doc.header().title(), Some("Doc 2"));
        assert_eq!(rendered(&doc), ["2 Doc 1"]);
    }
}
