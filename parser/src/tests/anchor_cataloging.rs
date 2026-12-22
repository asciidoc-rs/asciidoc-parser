//! Which of a content's inline anchors (`[[id]]`, `anchor:id[]`) the parse
//! catalogs, by the kind of content they are written in.
//!
//! Asciidoctor catalogs an inline anchor only while it **parses** a content it
//! scans for one. For a block's text that is a plain paragraph:
//! `Parser.catalog_inline_anchors` runs on the paragraph's raw lines in
//! `Parser.next_block` (`parser.rb`, around line 812), only on the path that
//! builds a `:paragraph`. That path also reads an admonition paragraph
//! (`NOTE: …`), a quoted paragraph (`"…"` then `-- Who`) and a Markdown quote,
//! and every paragraph inside a compound block. Every other block's text is
//! only **converted**: a paragraph that a style makes into another block, a
//! literal paragraph, and a delimited verbatim block. An anchor there is
//! rendered but never cataloged, so a cross-reference to it is reported. And
//! since the scan reads the raw lines, an anchor that only an attribute
//! reference puts into the text is never cataloged either.
//!
//! A line inside a list item that holds only a block anchor is not an inline
//! anchor, but where Asciidoctor reads it decides whether its ID is cataloged
//! at all; `block_anchor_line_in_a_list_item` covers it.
//!
//! Every expected value here was read from Asciidoctor 2.0.26:
//! `Asciidoctor.load(src, safe: :safe)`, `doc.catalog[:refs].keys`, and the
//! messages of a `MemoryLogger` at the `INFO` level, the anchors rendered being
//! read from `doc.convert`. Its `INFO: possible invalid reference: id` is this
//! crate's [`PossibleInvalidReference`], and its `WARN: id assigned to anchor
//! already in use: id` is [`DuplicateId`].
//!
//! [`PossibleInvalidReference`]: WarningKind::PossibleInvalidReference
//! [`DuplicateId`]: WarningKind::DuplicateId

use crate::{
    Document,
    blocks::{Block, TableCellContent},
    tests::prelude::*,
};

/// Asserts that `source` catalogs exactly `ids` (in any order) and raises
/// exactly `warnings`, in order, among its reference warnings: duplicate ids
/// and unresolved cross-references. Other warnings are not this module's
/// concern.
#[track_caller]
fn assert_catalog(source: &str, ids: &[&str], warnings: &[WarningKind]) -> Document {
    let doc = Parser::default().parse(source);

    let mut cataloged: Vec<&str> = doc.catalog().ids().collect();
    cataloged.sort_unstable();

    let mut expected = ids.to_vec();
    expected.sort_unstable();

    assert_eq!(cataloged, expected, "ids cataloged for {source:?}");

    let reference_warnings: Vec<WarningKind> = doc
        .warnings()
        .map(|warning| warning.kind.clone())
        .filter(|kind| {
            matches!(
                kind,
                WarningKind::DuplicateId { .. } | WarningKind::PossibleInvalidReference { .. }
            )
        })
        .collect();

    assert_eq!(reference_warnings, warnings, "warnings for {source:?}");

    doc
}

/// The reference text `doc` catalogs `id` with.
fn reftext<'a>(doc: &'a Document, id: &str) -> Option<&'a str> {
    doc.catalog()
        .entry(id)
        .and_then(|entry| entry.reftext.as_deref())
}

/// The blocks of `doc`, each as its context, `#` and its ID, and its
/// blocks in parentheses: `list(list_item(paragraph paragraph#x))`.
fn outline(doc: &Document) -> String {
    fn block_outline(block: &Block) -> String {
        let mut outline = block.raw_context().to_string();

        if let Some(id) = block.id() {
            outline = format!("{outline}#{id}");
        }

        let children: Vec<String> = block.child_blocks().map(block_outline).collect();
        if !children.is_empty() {
            outline = format!("{outline}({})", children.join(" "));
        }

        outline
    }

    doc.child_blocks()
        .map(block_outline)
        .collect::<Vec<_>>()
        .join(" ")
}

/// Asserts that `doc` renders an anchor for each of `ids`, in document order,
/// somewhere in its blocks' rendered content or its table cells' text.
#[track_caller]
fn assert_renders(doc: &Document, ids: &[&str]) {
    fn walk(block: &Block<'_>, out: &mut String) {
        if let Some(rendered) = block.rendered_content() {
            out.push_str(rendered);
            out.push('\n');
        }

        // A table's cells are not among its child blocks.
        if let Block::Table(table) = block {
            let rows = table
                .header_row()
                .into_iter()
                .chain(table.body_rows())
                .chain(table.footer_row());

            for cell in rows.flat_map(|row| row.cells()) {
                match cell.content() {
                    TableCellContent::Simple(content) => {
                        out.push_str(content.rendered());
                        out.push('\n');
                    }
                    TableCellContent::AsciiDoc(cell) => {
                        for child in cell.blocks() {
                            walk(child, out);
                        }
                    }
                }
            }
        }

        for child in block.child_blocks() {
            walk(child, out);
        }
    }

    let mut rendered = String::new();
    for block in doc.child_blocks() {
        walk(block, &mut rendered);
    }

    let anchors: Vec<&str> = rendered
        .match_indices("<a id=\"")
        .filter_map(|(at, open)| {
            let rest = rendered.get(at + open.len()..)?;
            rest.split_once("\"></a>").map(|(id, _)| id)
        })
        .collect();

    assert_eq!(anchors, ids, "anchors rendered in {rendered:?}");
}

fn unresolved(target: &str) -> WarningKind {
    WarningKind::PossibleInvalidReference {
        target: target.to_owned(),
    }
}

fn duplicate(id: &str) -> WarningKind {
    WarningKind::DuplicateId { id: id.to_owned() }
}

/// A paragraph that a style makes into a block of its own: Asciidoctor builds
/// it with `build_block`, which never scans its lines for an anchor.
mod styled_paragraph {
    use super::*;

    #[test]
    fn quote() {
        let doc = assert_catalog("[quote]\na [[q]]b\n\n<<q>>", &[], &[unresolved("q")]);
        assert_renders(&doc, &["q"]);
    }

    #[test]
    fn verse() {
        let doc = assert_catalog("[verse]\na [[v]]b\n\n<<v>>", &[], &[unresolved("v")]);
        assert_renders(&doc, &["v"]);
    }

    #[test]
    fn sidebar() {
        let doc = assert_catalog("[sidebar]\na [[sb]]b\n\n<<sb>>", &[], &[unresolved("sb")]);
        assert_renders(&doc, &["sb"]);
    }

    #[test]
    fn admonition_style() {
        let doc = assert_catalog("[NOTE]\na [[nb]]b\n\n<<nb>>", &[], &[unresolved("nb")]);
        assert_renders(&doc, &["nb"]);

        let doc = assert_catalog("[TIP]\na [[tp]]b\n\n<<tp>>", &[], &[unresolved("tp")]);
        assert_renders(&doc, &["tp"]);
    }

    #[test]
    fn example() {
        let doc = assert_catalog(
            "[example]\na [[exs]]b\n\n<<exs>>",
            &[],
            &[unresolved("exs")],
        );
        assert_renders(&doc, &["exs"]);
    }

    #[test]
    fn abstract_and_open() {
        let doc = assert_catalog("[abstract]\na [[ab]]b\n\n<<ab>>", &[], &[unresolved("ab")]);
        assert_renders(&doc, &["ab"]);

        let doc = assert_catalog("[open]\na [[op]]b\n\n<<op>>", &[], &[unresolved("op")]);
        assert_renders(&doc, &["op"]);
    }

    #[test]
    fn verbatim_and_pass_styles_with_macros() {
        for (source, id) in [
            ("[pass,subs=+macros]\na [[ps]]b\n\n<<ps>>", "ps"),
            ("[listing,subs=+macros]\na [[lst]]b\n\n<<lst>>", "lst"),
            ("[literal,subs=+macros]\na [[lit]]b\n\n<<lit>>", "lit"),
            ("[source,subs=+macros]\na [[src]]b\n\n<<src>>", "src"),
        ] {
            let doc = assert_catalog(source, &[], &[unresolved(id)]);
            assert_renders(&doc, &[id]);
        }
    }

    #[test]
    fn block_id_is_still_cataloged() {
        // The block's own id is the block's, registered as any block's is.
        let doc = assert_catalog(
            "[quote#qid]\na [[qx]]b\n\n<<qx>>",
            &["qid"],
            &[unresolved("qx")],
        );
        assert_renders(&doc, &["qx"]);
    }

    #[test]
    fn attached_to_a_list_item() {
        let doc = assert_catalog(
            "* a\n+\n[quote]\nb [[lq]]c\n\n<<lq>>",
            &[],
            &[unresolved("lq")],
        );
        assert_renders(&doc, &["lq"]);
    }

    #[test]
    fn leaves_the_id_free_for_a_paragraph() {
        // Asciidoctor catalogs only the paragraph's `q`, so neither order
        // raises a duplicate-id warning.
        let doc = assert_catalog("[quote]\na [[q]]b\n\n[[q]]c", &["q"], &[]);
        assert_renders(&doc, &["q", "q"]);

        let doc = assert_catalog("a [[x]]b\n\n[quote]\nc [[x]]d", &["x"], &[]);
        assert_renders(&doc, &["x", "x"]);
    }
}

/// Text that Asciidoctor reads verbatim, as a literal paragraph or between a
/// verbatim block's delimiters. Even under `subs=+macros`, which renders an
/// anchor there, it is never scanned for one.
mod verbatim {
    use super::*;

    #[test]
    fn listing_block() {
        let doc = assert_catalog(
            "[subs=+macros]\n----\na [[lm]]b\n----\n\n<<lm>>",
            &[],
            &[unresolved("lm")],
        );
        assert_renders(&doc, &["lm"]);
    }

    #[test]
    fn literal_block() {
        let doc = assert_catalog(
            "[subs=+macros]\n....\na [[dl]]b\n....\n\n<<dl>>",
            &[],
            &[unresolved("dl")],
        );
        assert_renders(&doc, &["dl"]);
    }

    #[test]
    fn passthrough_block() {
        let doc = assert_catalog(
            "[subs=+macros]\n++++\na [[pb]]b\n++++\n\n<<pb>>",
            &[],
            &[unresolved("pb")],
        );
        assert_renders(&doc, &["pb"]);
    }

    #[test]
    fn verse_block() {
        let doc = assert_catalog(
            "[verse]\n____\na [[vd]]b\n____\n\n<<vd>>",
            &[],
            &[unresolved("vd")],
        );
        assert_renders(&doc, &["vd"]);
    }

    #[test]
    fn literal_paragraph() {
        let doc = assert_catalog(
            "[subs=+macros]\n  a [[ilit]]b\n\n<<ilit>>",
            &[],
            &[unresolved("ilit")],
        );
        assert_renders(&doc, &["ilit"]);
    }
}

/// The `-- Who` line of a quoted paragraph or a Markdown quote. Asciidoctor
/// takes it off the paragraph's lines before it catalogs their anchors, and
/// only converts it.
mod credit_line {
    use super::*;

    #[test]
    fn quoted_paragraph() {
        assert_catalog("\"a\"\n-- Who [[ac]]\n\n<<ac>>", &[], &[unresolved("ac")]);
    }

    #[test]
    fn markdown_quote() {
        assert_catalog("> a\n> -- Who [[mc]]\n\n<<mc>>", &[], &[unresolved("mc")]);
    }
}

/// An anchor that reaches a content only through an attribute reference: the
/// raw lines Asciidoctor scans do not hold it.
mod attribute_reference {
    use super::*;

    #[test]
    fn paragraph() {
        let doc = assert_catalog(":a: [[ae]]x\n\n{a}\n\n<<ae>>", &[], &[unresolved("ae")]);
        assert_renders(&doc, &["ae"]);
    }

    #[test]
    fn admonition_paragraph() {
        let doc = assert_catalog(
            ":a: [[an]]x\n\nNOTE: {a}\n\n<<an>>",
            &[],
            &[unresolved("an")],
        );
        assert_renders(&doc, &["an"]);
    }

    #[test]
    fn anchor_macro() {
        let doc = assert_catalog(
            ":a: anchor:am[]x\n\n{a}\n\n<<am>>",
            &[],
            &[unresolved("am")],
        );
        assert_renders(&doc, &["am"]);
    }

    #[test]
    fn id_assembled_from_a_reference() {
        // `[[{id}]]` is no anchor until the reference is replaced, and the scan
        // reads the text before that.
        let doc = assert_catalog(
            ":id: foo\n\na [[{id}]]b\n\n<<foo>>",
            &[],
            &[unresolved("foo")],
        );
        assert_renders(&doc, &["foo"]);
    }

    #[test]
    fn list_item_text_below_its_first_line() {
        assert_catalog(
            ":a: [[ae]]x\n\n* y\n{a}\n\n<<ae>>",
            &[],
            &[unresolved("ae")],
        );
    }

    #[test]
    fn table_cell() {
        assert_catalog(
            ":a: [[ae]]x\n\n|===\n|{a}\n|===\n\n<<ae>>",
            &[],
            &[unresolved("ae")],
        );
    }

    #[test]
    fn beside_the_same_anchor_written_out() {
        // The written-out `ae` is cataloged; the one the reference adds is
        // only rendered, so it is no duplicate, wherever it falls.
        let doc = assert_catalog(":a: [[ae]]x\n\nb [[ae]]c {a}", &["ae"], &[]);
        assert_renders(&doc, &["ae", "ae"]);

        let doc = assert_catalog(":a: [[ae]]x\n\nb {a} [[ae]]c", &["ae"], &[]);
        assert_renders(&doc, &["ae", "ae"]);
    }

    #[test]
    fn reference_text_from_a_reference_is_cataloged() {
        // Only the reference text comes from the attribute here; the anchor
        // itself is written out.
        let doc = assert_catalog(":r: Ref\n\na [[x,{r}]]b\n\n<<x>>", &["x"], &[]);
        assert_renders(&doc, &["x"]);
        assert_eq!(reftext(&doc, "x"), Some("Ref"));
    }

    #[test]
    fn beside_the_same_anchor_with_other_reference_text() {
        // Which of the two is cataloged shows in its reference text: the one
        // written out, wherever the reference falls.
        //
        // That holds in a text that is not its source verbatim too, of one line
        // or more (a comment line dropped from the paragraph, an indent lost),
        // as it does in Asciidoctor 2.0.26: the anchors cataloged are read from
        // the text before any substitution, not matched to the tree's.
        for source in [
            ":a: [[x,Wrong]]v\n\nb {a} [[x,Right]]\n\n<<x>>",
            ":a: [[x,Wrong]]v\n\nb [[x,Right]] {a}\n\n<<x>>",
            ":a: [[x,Wrong]]v\n\na {a} [[x,Right]]\n// c\nb\n\n<<x>>",
            ":a: [[x,Wrong]]v\n\na {a} [[x,Right]]\n// c\n\n<<x>>",
            ":a: [[x,Wrong]]v\n\n[normal]\n  a {a} [[x,Right]]\n\n<<x>>",
        ] {
            let doc = assert_catalog(source, &["x"], &[]);
            assert_eq!(reftext(&doc, "x"), Some("Right"), "{source:?}");
        }
    }

    #[test]
    fn list_item_text_beside_the_same_anchor_on_its_first_line() {
        // The anchor written on the first line is not cataloged, and the one
        // the reference adds below it is not either.
        assert_catalog(
            ":a: [[x]]v\n\n* text [[x]]\n{a}\n\n<<x>>",
            &[],
            &[unresolved("x")],
        );

        // One that leads the first line is.
        assert_catalog(":a: [[x]]v\n\n* [[x]]text\n{a}\n\n<<x>>", &["x"], &[]);
    }
}

/// A content whose text is not a verbatim slice of its source: a paragraph or a
/// list item's text that a comment line was dropped from, lines that lost
/// their indent, or a CRLF source. Its lines still line up with its source's,
/// and its nodes are located on the source line each was read from, so its
/// anchors are matched to the ones its text spells by where they are written,
/// as a verbatim text's are.
mod text_not_verbatim {
    use super::*;

    #[test]
    fn repeated_anchor() {
        assert_catalog("a [[x]]\n// c\nb [[x]]", &["x"], &[duplicate("x")]);
    }

    #[test]
    fn anchor_in_the_comment_line() {
        // The comment line is not part of the text Asciidoctor scans, so the
        // `c` written there does not let the reference's `c` be cataloged.
        assert_catalog(
            ":a: [[c]]v\n\na {a}\n// [[c]]\nb\n\n<<c>>",
            &[],
            &[unresolved("c")],
        );
    }

    #[test]
    fn beside_the_same_anchor_from_a_reference() {
        assert_catalog(":a: [[x]]v\n\na [[x]]\n// c\nb {a}\n\n<<x>>", &["x"], &[]);
    }

    #[test]
    fn reference_ahead_of_the_same_anchor_with_other_reference_text() {
        // The reference's anchor comes first, but it is located at the
        // reference, where the text spells none, so the one cataloged is the
        // one written out, with its reference text.
        for source in [
            // A comment line dropped below the line.
            ":a: [[x,Wrong]]v\n\na {a} [[x,Right]]\n// c\nb\n\n<<x>>",
            // One dropped above the line, in a list item's text below its
            // first line.
            ":a: [[x,Wrong]]v\n\n* t\n// c\nb {a} [[x,Right]]\n\n<<x>>",
            // One dropped below it, in a list item's or a description-list
            // item's text.
            ":a: [[x,Wrong]]v\n\n* t\nb {a} [[x,Right]]\n// c\nc\n\n<<x>>",
            ":a: [[x,Wrong]]v\n\nt:: d\nb {a} [[x,Right]]\n// c\nc\n\n<<x>>",
            // In an admonition paragraph.
            ":a: [[x,Wrong]]v\n\nNOTE: a {a} [[x,Right]]\n// c\nb\n\n<<x>>",
            // Behind special characters, whose replacements are longer than
            // the characters.
            ":a: [[x,Wrong]]v\n\na < {a} & [[x,Right]]\n// c\nb\n\n<<x>>",
            // Lines that lost their indent.
            ":a: [[x,Wrong]]v\n\n[normal]\n  a {a} [[x,Right]]\n  b\n\n<<x>>",
            // A CRLF source.
            ":a: [[x,Wrong]]v\r\n\r\na {a} [[x,Right]]\r\nb\r\n\r\n<<x>>",
        ] {
            let doc = assert_catalog(source, &["x"], &[]);
            assert_eq!(reftext(&doc, "x"), Some("Right"), "{source:?}");
        }
    }

    #[test]
    fn reference_and_the_same_anchor_on_either_side_of_the_comment_line() {
        for source in [
            ":a: [[x,Wrong]]v\n\na {a}\n// c\n[[x,Right]] b\n\n<<x>>",
            // Inside a span that runs across the comment line.
            ":a: [[x,Wrong]]v\n\n*b {a}\n// c\n[[x,Right]] c*\n\n<<x>>",
        ] {
            let doc = assert_catalog(source, &["x"], &[]);
            assert_eq!(reftext(&doc, "x"), Some("Right"), "{source:?}");
        }
    }

    #[test]
    fn list_item_text_beside_the_same_anchor_on_its_first_line() {
        // The first line's anchor is left out, and the one the reference adds
        // below it is too, since the text does not spell it.
        assert_catalog(
            ":a: [[x]]v\n\n* text [[x]]\n// c\n{a}\n\n<<x>>",
            &[],
            &[unresolved("x")],
        );

        assert_catalog(
            ":a: [[x]]v\n\n* text\n// c\n[[x]] {a}\n\n<<x>>",
            &["x"],
            &[],
        );
    }
}

/// A content of one line whose text is not its source's own: it lost its
/// indent, or its source runs on over a comment line below it. Its one line
/// does not line up with its source, so its anchors are located only at the
/// whole content, and they are matched to the ones its text spells by id, in
/// order.
mod one_line_not_verbatim {
    use super::*;

    #[test]
    fn repeated_anchor() {
        for source in ["[normal]\n  a [[x]] b [[x]]", "a [[x]] b [[x]]\n// c"] {
            assert_catalog(source, &["x"], &[duplicate("x")]);
        }
    }
}

/// The paragraphs Asciidoctor does catalog, which this crate must keep
/// cataloging.
mod still_cataloged {
    use super::*;

    #[test]
    fn admonition_paragraph() {
        let doc = assert_catalog("NOTE: a [[n]]b\n\n<<n>>", &["n"], &[]);
        assert_renders(&doc, &["n"]);
    }

    #[test]
    fn quoted_paragraph() {
        let doc = assert_catalog("\"a [[aq]]b\"\n-- Who\n\n<<aq>>", &["aq"], &[]);
        assert_renders(&doc, &["aq"]);
    }

    #[test]
    fn paragraph_inside_a_compound_block() {
        let doc = assert_catalog("====\na [[ex]]b\n====\n\n<<ex>>", &["ex"], &[]);
        assert_renders(&doc, &["ex"]);

        let doc = assert_catalog("____\na [[qd]]b\n____\n\n<<qd>>", &["qd"], &[]);
        assert_renders(&doc, &["qd"]);
    }

    #[test]
    fn normal_style() {
        let doc = assert_catalog("[normal]\na [[nm]]b\n\n<<nm>>", &["nm"], &[]);
        assert_renders(&doc, &["nm"]);

        // `normal` makes even an indented paragraph an ordinary one.
        let doc = assert_catalog("[normal]\n  a [[ni]]b\n\n<<ni>>", &["ni"], &[]);
        assert_renders(&doc, &["ni"]);
    }

    #[test]
    fn style_that_is_not_a_paragraph_style() {
        // Asciidoctor drops a style it does not recognize for a paragraph, and
        // `stem` is not one of its paragraph styles, so each is a plain
        // paragraph.
        let doc = assert_catalog("[foo]\na [[uk]]b\n\n<<uk>>", &["uk"], &[]);
        assert_renders(&doc, &["uk"]);

        let doc = assert_catalog("[stem]\na [[st]]b\n\n<<st>>", &["st"], &[]);
        assert_renders(&doc, &["st"]);
    }

    #[test]
    fn only_the_first_of_two_adjacent_anchors() {
        // Asciidoctor's scan tests the character before an anchor by consuming
        // it, and the first anchor's match has already consumed the `]` before
        // the second, so it catalogs only `p1`, though it renders both.
        let doc = assert_catalog(
            "a [[p1]][[p2]]b\n\n<<p1>> <<p2>>",
            &["p1"],
            &[unresolved("p2")],
        );
        assert_renders(&doc, &["p1", "p2"]);
    }

    #[test]
    fn the_anchor_found_of_two_with_one_id() {
        // The scan skips the first `x`, written directly after `p`, and finds
        // the second, so the one cataloged is the second, with its reference
        // text.
        let doc = assert_catalog(
            "a [[p]][[x,First]] [[x,Second]]b\n\n<<x>>",
            &["p", "x"],
            &[],
        );
        assert_renders(&doc, &["p", "x", "x"]);
        assert_eq!(reftext(&doc, "x"), Some("Second"));
    }

    #[test]
    fn paragraph_attached_to_a_list_item() {
        let doc = assert_catalog("* a\n+\nb [[lp]]c\n\n<<lp>>", &["lp"], &[]);
        assert_renders(&doc, &["lp"]);
    }
}

/// A line inside a list item that holds only a block anchor (or a block
/// attribute list). Asciidoctor's `read_lines_for_list_item` keeps that line in
/// an item of any list but a description list, whether or not a list
/// continuation attaches it. So it decorates the next block in the item, or
/// nothing: it never reaches a block below the list.
///
/// Where the line heads the lines below the marker line, with only comment
/// lines above it, Asciidoctor's `parse_list_item` reads it as metadata of the
/// item's own text (`next_block` with `text_only`). It folds the text below it
/// into the item's text and catalogs its ID, though no element carries it.
mod block_anchor_line_in_a_list_item {
    use super::*;

    /// The rendered text of each block in the first item of the first list in
    /// `doc`.
    fn first_item_texts(doc: &Document) -> Vec<&str> {
        doc.child_blocks()
            .next()
            .and_then(|list| list.child_blocks().next())
            .map(|item| {
                item.child_blocks()
                    .filter_map(|block| block.rendered_content())
                    .collect()
            })
            .unwrap_or_default()
    }

    #[test]
    fn last_line_of_an_item_decorates_nothing() {
        assert_catalog("* f\nf\n[[x,Right]]\n\n<<x>>", &[], &[unresolved("x")]);
        assert_catalog(
            "* f\nf\n// c\n[[x,Right]]\n\n<<x>>",
            &[],
            &[unresolved("x")],
        );
        assert_catalog("* f\nf\n[[x,Right]]", &[], &[]);
        assert_catalog("* f\nf\n[#x]\n\n<<x>>", &[], &[unresolved("x")]);

        // Also where it heads the lines below the marker line.
        assert_catalog("* f\n[[x,Right]]", &[], &[]);
        assert_catalog("* f\n[[x,Right]]\n// c", &[], &[]);
    }

    #[test]
    fn in_every_kind_of_list_but_a_description_list() {
        assert_catalog(". f\nf\n[[x,Right]]\n\n<<x>>", &[], &[unresolved("x")]);
        assert_catalog("<1> f\nf\n[[x,Right]]\n\n<<x>>", &[], &[unresolved("x")]);
        assert_catalog(
            "* a\n** f\nf\n[[x,Right]]\n\n<<x>>",
            &[],
            &[unresolved("x")],
        );

        // A description list gives the line back to the lines around it, where
        // it decorates the next block.
        assert_catalog("term:: f\n[[x,Right]]\n\n<<x>>", &["x"], &[]);

        // Unless a list follows it, past blank lines and further metadata,
        // which is then nested in the item.
        let doc = assert_catalog("a:: b\n[loweralpha]\n\n[[x]]\n. Boo\n\n<<x>>", &["x"], &[]);
        assert_eq!(
            outline(&doc),
            "list(list_item(paragraph list#x(list_item(paragraph)))) paragraph"
        );

        // So does a description list for an item nested in it: it reads its
        // lines first.
        assert_catalog(
            "* f\nterm:: d\n[[x,Right]]\n\n<<x>>",
            &[],
            &[unresolved("x")],
        );
    }

    #[test]
    fn above_a_later_item() {
        assert_catalog("* f\nf\n[[x,Right]]\n* g\n\n<<x>>", &[], &[unresolved("x")]);
        assert_catalog(
            "* a\n** f\nf\n[[x,Right]]\n* g\n\n<<x>>",
            &[],
            &[unresolved("x")],
        );
        assert_catalog(
            "* a\n[[x,Right]]\n// c\n* b\n\n<<x>>",
            &[],
            &[unresolved("x")],
        );

        // A list continuation attaches the lines past a blank line, but no
        // block follows them in the item.
        assert_catalog(
            "* a\n+\n[[x]]\n\n[[y]]\n* b\n\n<<x>> <<y>>",
            &[],
            &[unresolved("x"), unresolved("y")],
        );
        assert_catalog(
            "* a\n** b\n+\n[[x]]\n\n[[y]]\n* c\n\n<<x>> <<y>>",
            &[],
            &[unresolved("x"), unresolved("y")],
        );

        // A description list nested in the item keeps the line past a blank
        // line only above a list nested in it.
        assert_catalog("* a\nb:: c\n[[x]]\n\n* d\n\n<<x>>", &[], &[unresolved("x")]);
    }

    #[test]
    fn above_a_delimited_block_that_ends_the_list() {
        assert_catalog(
            "* f\nf\n[[x,Right]]\n----\nl\n----\n\n<<x>>",
            &[],
            &[unresolved("x")],
        );

        // A comment block is a delimited block too.
        assert_catalog(
            "* a\nb\n[[x]]\n////\nc\n////\nd\n\n<<x>>",
            &[],
            &[unresolved("x")],
        );
        assert_catalog(
            "* a\n[[x]]\n////\nc\n////\nb\n\n<<x>>",
            &[],
            &[unresolved("x")],
        );
    }

    #[test]
    fn above_a_metadata_line_past_a_blank_line() {
        // The blank line ends the item, so the anchor below it decorates the
        // list that follows, and the one above it nothing.
        assert_catalog(
            "* a\nb\n[[x]]\n\n[[y]]\n** c\n\n<<x>> <<y>>",
            &["y"],
            &[unresolved("x")],
        );
    }

    #[test]
    fn decorating_a_block_in_the_item() {
        for source in [
            "* f\nf\n[[x,Right]]\ng\n\n<<x>>",
            "* f\nf\n[[x,Right]]\n+\ng\n\n<<x>>",
            "* f\nf\n[[x,Right]]\n** g\n\n<<x>>",
            "* f\nf\n[[x,Right]]\n\n** g\n\n<<x>>",
            "* a\n[[x,Right]]\n// c\n** b\n\n<<x>>",
            "* a\n[NOTE]\n[[x,Right]]\nb\n\n<<x>>",
        ] {
            let doc = assert_catalog(source, &["x"], &[]);
            assert_eq!(reftext(&doc, "x"), Some("Right"), "for {source:?}");
        }
    }

    #[test]
    fn decorating_a_block_in_the_item_past_a_blank_line() {
        // Past a blank line, an indented (literal) line or a list continuation
        // is still the item's, and so is the block that the anchor decorates.
        for source in [
            "* a\nb\n[[x]]\n\n  lit\n\n<<x>>",
            "* a\nb\n[[x]]\n\n+\nc\n\n<<x>>",
        ] {
            let doc = assert_catalog(source, &["x"], &[]);
            assert_eq!(
                outline(&doc),
                "list(list_item(paragraph paragraph#x)) paragraph",
                "for {source:?}"
            );
        }

        // So is a nested list that the lines attached by a list continuation
        // decorate, though more of them follow the blank line.
        for source in [
            "* parent\n+\n[[x]]\n\n** child\n\n<<x>>",
            "* a\n+\n[loweralpha]\n\n[[x]]\n. Boo\n\n<<x>>",
        ] {
            let doc = assert_catalog(source, &["x"], &[]);
            assert_eq!(
                outline(&doc),
                "list(list_item(paragraph list#x(list_item(paragraph)))) paragraph",
                "for {source:?}"
            );
        }
    }

    #[test]
    fn heading_the_items_lines_above_nothing() {
        // The item's own text is the inline anchor, which is cataloged; the
        // block anchor below it decorates nothing.
        let doc = assert_catalog("* [[x,Right]]\n// c\n[[x,Dup]]\n\n<<x>>", &["x"], &[]);
        assert_eq!(reftext(&doc, "x"), Some("Right"));

        // `BlockAnchorRx` reads the whole line as one block anchor, with the
        // reference text `First]] {a} [[x,Second`.
        assert_catalog(
            ":a: [[x,Wrong]]v\n\n* f\n// c\n[[x,First]] {a} [[x,Second]]\n\n<<x>>",
            &[],
            &[unresolved("x")],
        );
    }

    #[test]
    fn heading_the_items_lines_above_more_of_its_text() {
        // The lines below the anchor are the item's text, even one that would
        // otherwise be a block title or an attribute entry.
        for (source, text) in [
            ("* a\n[[x,Right]]\nb\n\n<<x>>", "a\nb"),
            ("* a\n[[x,Right]]\n.T\n\n<<x>>", "a\n.T"),
            ("* a\n[[x,Right]]\n:k: v\n\n<<x>>", "a\n:k: v"),
            ("* a\n[[x,Right]]\n+\n\nb\n\n<<x>>", "a\nb"),
            ("* a\n[[x,Right]]\n\n+\nb\n\n<<x>>", "a\nb"),
            ("* a\n[discrete#x,reftext=Right]\nb\n\n<<x>>", "a\nb"),
        ] {
            let doc = assert_catalog(source, &["x"], &[]);
            assert_eq!(reftext(&doc, "x"), Some("Right"), "for {source:?}");
            assert_eq!(first_item_texts(&doc), [text], "for {source:?}");
            assert_eq!(
                outline(&doc),
                "list(list_item(paragraph)) paragraph",
                "for {source:?}"
            );
        }
    }

    #[test]
    fn heading_the_items_lines_below_an_anchor_on_the_marker_line() {
        // The marker line's anchor is rendered but, not leading the text, not
        // cataloged; the folded text's anchor is. Skipping the metadata lines
        // must not shift either one's place in the text.
        let doc = assert_catalog(
            "* a [[bad]]\n[[meta]]\nb\n\n<<bad>>",
            &["meta"],
            &[unresolved("bad")],
        );
        assert_renders(&doc, &["bad"]);

        for source in [
            "* a [[bad]]\n[[meta]]\nb [[ok]]\n\n<<bad>> <<ok>>",
            "* a [[bad]]\n[[meta]]\n+\nb [[ok]]\n\n<<bad>> <<ok>>",
            "* a [[bad]]\n// c\n[[meta]]\n// d\nb [[ok]]\n\n<<bad>> <<ok>>",
        ] {
            let doc = assert_catalog(source, &["meta", "ok"], &[unresolved("bad")]);
            assert_renders(&doc, &["bad", "ok"]);
        }
    }

    #[test]
    fn heading_the_items_lines_with_no_id() {
        let doc = assert_catalog("* a\n[.r]\nb", &[], &[]);
        assert_eq!(first_item_texts(&doc), ["a\nb"]);
        assert_eq!(outline(&doc), "list(list_item(paragraph))");
    }

    #[test]
    fn heading_the_items_lines_with_reference_text_attribute() {
        // The `reftext` attribute is the reference text, even beside an
        // anchor's.
        let doc = assert_catalog("* a\n[#x,reftext=R]\nb\n\n<<x>>", &["x"], &[]);
        assert_eq!(reftext(&doc, "x"), Some("R"));

        let doc = assert_catalog("* a\n[[x,A]]\n[reftext=B]\nb\n\n<<x>>", &["x"], &[]);
        assert_eq!(reftext(&doc, "x"), Some("B"));
    }

    #[test]
    fn heading_the_items_lines_with_two_anchors() {
        // A list continuation between them is read as a blank line, and the
        // second anchor replaces the first.
        let doc = assert_catalog(
            "* a\n[[x]]\n+\n[[y]]\nb\n\n<<x>> <<y>>",
            &["y"],
            &[unresolved("x")],
        );
        assert_eq!(first_item_texts(&doc), ["a\nb"]);
    }

    #[test]
    fn heading_the_items_lines_above_a_discrete_heading() {
        // The heading is a block of the item's own, not folded text.
        for source in [
            "* a\n[discrete#h]\n== H\n\n<<h>>",
            "* a\n[float#h]\n=== H\n\n<<h>>",
        ] {
            let doc = assert_catalog(source, &["h"], &[]);
            assert_eq!(
                outline(&doc),
                "list(list_item(paragraph floating_title#h)) paragraph",
                "for {source:?}"
            );
        }
    }

    #[test]
    fn heading_the_items_lines_above_an_inline_anchor_with_its_id() {
        // The inline anchor in the folded text is cataloged first.
        let doc = assert_catalog(
            "* a\n[[x,Block]]\nb [[x,Inline]]\n\n<<x>>",
            &["x"],
            &[duplicate("x")],
        );
        assert_eq!(reftext(&doc, "x"), Some("Inline"));
    }

    #[test]
    fn heading_the_items_lines_above_adjacent_list_continuations() {
        // The second of two adjacent list continuations is text, which the
        // anchor decorates.
        let doc = assert_catalog(
            "* a\n[[x]]\n+\n+\n[#s]\n\n<<x>> <<s>>",
            &["x"],
            &[unresolved("s")],
        );
        assert_eq!(first_item_texts(&doc), ["a\n+"]);
    }

    #[test]
    fn heading_the_items_lines_above_an_attached_title_line() {
        // The title line is folded into the item's text, and the list
        // continuation above it still attaches what follows it, past a blank
        // line.
        let doc = assert_catalog("* a\n[[x,Right]]\n+\n.T\n\n<<x>>", &["x"], &[]);
        assert_eq!(reftext(&doc, "x"), Some("Right"));
        assert_eq!(
            first_item_texts(&doc),
            ["a\n.T", "<a href=\"#x\">Right</a>"]
        );

        assert_catalog("* a\n[[x]]\n+\n.T\n[#s]\nb\n\n<<s>>", &["s", "x"], &[]);
    }

    #[test]
    fn above_a_list_continuation_past_a_blank_line() {
        // In an item that no other item contains, the list continuation keeps
        // the item reading past the blank line, and the anchor decorates the
        // block that it attaches. That holds inside a delimited block within an
        // item too, where the list is not nested in an item of its own reader.
        for (source, expected) in [
            (
                "* a\nb\n[[x]]\n\n+\nc\n\n<<x>>",
                "list(list_item(paragraph paragraph#x)) paragraph",
            ),
            (
                "* a\n+\n====\n* b\nt\n[[x]]\n\n+\nc\n====\n\n<<x>>",
                "list(list_item(paragraph example(list(list_item(paragraph paragraph#x))))) \
                 paragraph",
            ),
        ] {
            let doc = assert_catalog(source, &["x"], &[]);
            assert_eq!(outline(&doc), expected, "for {source:?}");
        }

        // In an item nested in another, it ends the item instead, and attaches
        // the block to an ancestor item; the anchor decorates nothing.
        for (source, expected) in [
            (
                "* a\n** b\n[[x]]\n\n+\nc\n\n<<x>>",
                "list(list_item(paragraph list(list_item(paragraph)) paragraph)) paragraph",
            ),
            (
                "* a\n** b\nt\n[[x]]\n\n+\nc\n\n<<x>>",
                "list(list_item(paragraph list(list_item(paragraph)) paragraph)) paragraph",
            ),
            (
                "* a\n- h\n. o\n[[x]]\n\n+\nc\n\n<<x>>",
                "list(list_item(paragraph list(list_item(paragraph list(list_item(paragraph)))) \
                 paragraph)) paragraph",
            ),
        ] {
            let doc = assert_catalog(source, &[], &[unresolved("x")]);
            assert_eq!(outline(&doc), expected, "for {source:?}");
        }
    }

    #[test]
    fn above_a_callout_list_past_a_blank_line() {
        // A callout list that continues none in the hierarchy ends the item at
        // the blank line, so the anchor above it decorates nothing. Directly
        // below it, the callout list is nested in the item, and decorated.
        for source in [
            "* item\n[[x]]\n\n<1> co\n\n<<x>>",
            "* item\nb\n[[x]]\n\n<1> co\n\n<<x>>",
        ] {
            let doc = assert_catalog(source, &[], &[unresolved("x")]);
            assert_eq!(
                outline(&doc),
                "list(list_item(paragraph)) list(list_item(paragraph)) paragraph",
                "for {source:?}"
            );
        }

        let doc = assert_catalog("* item\n[[x]]\n<1> co\n\n<<x>>", &["x"], &[]);
        assert_eq!(
            outline(&doc),
            "list(list_item(paragraph list#x(list_item(paragraph)))) paragraph"
        );
    }

    #[test]
    fn heading_the_items_lines_above_a_trailing_list_continuation() {
        // Asciidoctor drops a list continuation that ends an item's lines, even
        // the second of two adjacent ones, so the anchor decorates nothing.
        // Further adjacent ones are not read into the item at all.
        for source in [
            "* a\n[[p]]\n+\n+",
            "* a\n[[p]]\n+\n+\n+",
            "* a\n[[p]]\n+\n+\n* b\n\n<<p>>",
            "* a\n[[p]]\n+\n+\n----\nl\n----\n\n<<p>>",
            "* a\n[[p]]\n+\n+\n\nz\n\n<<p>>",
            "* a\n[[p]]\n+\n+\n+\n* b\n\n<<p>>",
            "- h\n[[p]]\n\n+\n+\n+\n\n<<p>>",
        ] {
            let unresolved_p: &[_] = if source.ends_with("<<p>>") {
                &[unresolved("p")]
            } else {
                &[]
            };
            assert_catalog(source, &[], unresolved_p);
        }

        // Where the item reads on below it, it is text that the anchor
        // decorates.
        let doc = assert_catalog("* a\n[[p]]\n+\n+\n\n** b\n\n<<p>>", &["p"], &[]);
        assert_eq!(first_item_texts(&doc), ["a\n+"]);
        assert_eq!(
            outline(&doc),
            "list(list_item(paragraph list(list_item(paragraph)))) paragraph"
        );
    }

    #[test]
    fn outside_a_list() {
        let doc = assert_catalog(
            ":a: [[x,Wrong]]v\n\n{a} [[x,Right]]\n[[x,Other]]\n\n<<x>>",
            &["x"],
            &[duplicate("x")],
        );
        assert_eq!(reftext(&doc, "x"), Some("Right"));
    }
}

/// Where Asciidoctor's cataloging is an artifact of how it is written, and
/// this crate deliberately does not copy it.
mod deliberate_divergence {
    use super::*;

    #[test]
    fn markdown_quote_paragraph_is_cataloged_once() {
        // Asciidoctor 2.0.26 catalogs `md` and logs `WARN: id assigned to
        // anchor already in use: md`: it parses the quote's lines as the
        // quote's paragraph, cataloging their anchors, and then catalogs the
        // same lines again as it finishes the Markdown quote in `next_block`.
        // A single anchor is no duplicate, so this crate catalogs it once and
        // raises no warning.
        let doc = assert_catalog("> a [[md]]b\n\n<<md>>", &["md"], &[]);
        assert_renders(&doc, &["md"]);

        let doc = assert_catalog("> a [[md]]b\n> c [[md2]]d", &["md", "md2"], &[]);
        assert_renders(&doc, &["md", "md2"]);

        // A real duplicate is still reported, once, as it is in an ordinary
        // paragraph (`a [[md]]b [[md]]c`). Asciidoctor reports this one three
        // times.
        assert_catalog("> a [[md]]b [[md]]c", &["md"], &[duplicate("md")]);
    }

    #[test]
    fn anchor_spelled_in_a_passthrough_is_not_cataloged() {
        // Asciidoctor 2.0.26 catalogs `pt` for each of these and reports
        // nothing, because `catalog_inline_anchors` scans the paragraph's raw
        // lines before the passthroughs are extracted. But the passthrough
        // renders `[[pt]]` as text, so no element has the id, and `<<pt>>`
        // links to a fragment that does not exist. This crate catalogs only
        // anchors that render, so it reports the reference. The link is
        // `<a href="#pt">[pt]</a>` in both.
        for source in [
            "a +[[pt]]+ b\n\n<<pt>>",
            "a ++[[pt]]++ b\n\n<<pt>>",
            "a +++[[pt]]+++ b\n\n<<pt>>",
            "a `+[[pt]]+` b\n\n<<pt>>",
            "a $$[[pt]]$$ b\n\n<<pt>>",
            "a pass:[ [[pt]]] b\n\n<<pt>>",
            "a +anchor:pt[]+ b\n\n<<pt>>",
            // Asciidoctor's link shows the reference text, `Text`, instead.
            "a +[[pt,Text]]+ b\n\n<<pt>>",
            // Any paragraph that Asciidoctor scans.
            "NOTE: a +[[pt]]+ b\n\n<<pt>>",
            "* a\n+\nb +[[pt]]+ c\n\n<<pt>>",
        ] {
            let doc = assert_catalog(source, &[], &[unresolved("pt")]);
            assert_renders(&doc, &[]);
        }

        // An attribute reference can render an anchor with the same id.
        // Neither implementation catalogs that one (see `attribute_reference`),
        // but Asciidoctor's `<<pt>>` lands on it all the same: the passthrough
        // has already cataloged the id, so it reports nothing, and the link
        // shows the passthrough's reference text, `P`. This crate reports the
        // reference, as it does for `{a}` alone.
        let doc = assert_catalog(
            ":a: [[pt,LBL]]x\n\na +[[pt,P]]+ b {a}\n\n<<pt>>",
            &[],
            &[unresolved("pt")],
        );
        assert_renders(&doc, &["pt"]);

        // Asciidoctor's scan misses these, so it reports the reference too.
        // The scan takes a shorthand right after a `[` for the inner `[[pt]]`
        // of a `[[[pt]]]`. And it never reads the text of a list item, a
        // description or a table cell, where Asciidoctor looks for no more
        // than a leading anchor.
        for source in [
            "a pass:[[[pt]]] b\n\n<<pt>>",
            "* a +[[pt]]+ b\n\n<<pt>>",
            "term:: a +[[pt]]+ b\n\n<<pt>>",
            "|===\n|a +[[pt]]+ b\n|===\n\n<<pt>>",
        ] {
            let doc = assert_catalog(source, &[], &[unresolved("pt")]);
            assert_renders(&doc, &[]);
        }

        // That check reads a table cell's text: a real anchor there is found.
        assert_renders(&Parser::default().parse("|===\n|a [[pt]]b\n|==="), &["pt"]);
    }

    #[test]
    fn anchor_spelled_in_a_passthrough_is_no_duplicate() {
        // Asciidoctor 2.0.26 catalogs the passthrough's `pt` first, then logs
        // `WARN: id assigned to anchor already in use: pt` for the real anchor,
        // in the same paragraph or a later one. Its `<<pt>>` also shows the
        // passthrough's reference text, `Wrong`. This crate catalogs only the
        // real anchor, with its own reference text, and reports no duplicate.
        for source in [
            "a +[[pt,Wrong]]+ b [[pt,Right]]c\n\n<<pt>>",
            "a +[[pt,Wrong]]+ b\n\nc [[pt,Right]]d\n\n<<pt>>",
        ] {
            let doc = assert_catalog(source, &["pt"], &[]);
            assert_renders(&doc, &["pt"]);

            assert_eq!(
                reftext(&doc, "pt"),
                Some("Right"),
                "reference text for {source:?}"
            );
        }
    }
}

/// A block attribute line or block anchor above a later term of a description
/// list ends that list, and decorates the new list that the term starts.
mod attribute_line_above_a_later_description_list_term {
    use super::*;

    const TWO_LISTS: &str = "list(list_item(paragraph)) list#x(list_item(paragraph)) paragraph";

    #[test]
    fn directly_above_the_term() {
        for source in [
            "a:: b\n[[x]]\nc:: d\n\n<<x>>",
            "a:: b\n[#x]\nc:: d\n\n<<x>>",
            "a:: b\n[.r]\n[[x]]\nc:: d\n\n<<x>>",
            "a:: b\n[[x]]\n// comment\nc:: d\n\n<<x>>",
        ] {
            let doc = assert_catalog(source, &["x"], &[]);
            assert_eq!(outline(&doc), TWO_LISTS, "blocks for {source:?}");
        }
    }

    #[test]
    fn past_a_blank_line() {
        for source in [
            "a:: b\n[[x]]\n\nc:: d\n\n<<x>>",
            "a:: b\n[#x]\n\n\nc:: d\n\n<<x>>",
        ] {
            let doc = assert_catalog(source, &["x"], &[]);
            assert_eq!(outline(&doc), TWO_LISTS, "blocks for {source:?}");
        }
    }

    #[test]
    fn puts_its_attributes_on_the_new_list() {
        let doc = Parser::default().parse("a:: b\n[.r]\nc:: d\ne:: f");
        let lists: Vec<&Block> = doc.child_blocks().collect();

        assert_eq!(lists.len(), 2);
        assert!(lists[0].roles().is_empty());
        assert_eq!(lists[1].roles(), vec!["r"]);

        // The later terms stay together, and none of them carries the role.
        assert_eq!(lists[1].child_blocks().count(), 2);
        assert!(
            lists[1]
                .child_blocks()
                .all(|item| item.attrlist().is_none())
        );
    }

    #[test]
    fn that_supplies_nothing() {
        for source in [
            "a:: b\n[]\nc:: d",
            "a:: b\n[[]]\nc:: d",
            "a:: b\n[[]]\n\nc:: d",
        ] {
            let doc = assert_catalog(source, &[], &[]);
            assert_eq!(
                outline(&doc),
                "list(list_item(paragraph)) list(list_item(paragraph))",
                "blocks for {source:?}"
            );
        }
    }

    #[test]
    fn below_a_term_with_no_text() {
        let doc = assert_catalog("a::\n[[x]]\nc:: d\n\n<<x>>", &["x"], &[]);
        assert_eq!(
            outline(&doc),
            "list(list_item) list#x(list_item(paragraph)) paragraph"
        );
    }

    #[test]
    fn below_a_nested_list() {
        for source in [
            "a:: b\n* y\n[[x]]\nc:: d\n\n<<x>>",
            "a:: b\n* y\n[[x]]\n\nc:: d\n\n<<x>>",
        ] {
            let doc = assert_catalog(source, &["x"], &[]);
            assert_eq!(
                outline(&doc),
                "list(list_item(paragraph list(list_item(paragraph)))) \
                 list#x(list_item(paragraph)) paragraph",
                "blocks for {source:?}"
            );
        }
    }

    #[test]
    fn in_a_nested_description_list() {
        // The new list is nested in the same item as the one that ended.
        for source in [
            "* h\na:: b\n[[x]]\nc:: d\n\n<<x>>",
            "* h\na:: b\n[[x]]\n\nc:: d\n\n<<x>>",
            "g:: h\na::: b\n[[x]]\nc::: d\n\n<<x>>",
        ] {
            let doc = assert_catalog(source, &["x"], &[]);
            assert_eq!(
                outline(&doc),
                "list(list_item(paragraph list(list_item(paragraph)) \
                 list#x(list_item(paragraph)))) paragraph",
                "blocks for {source:?}"
            );
        }
    }

    #[test]
    fn above_an_item_of_an_enclosing_list_of_another_kind() {
        // The line is the outer item's, and decorates nothing there.
        for source in [
            "* h\na:: b\n[[x]]\n* i\n\n<<x>>",
            "* h\na:: b\n[[x]]\n\n* i\n\n<<x>>",
        ] {
            let doc = assert_catalog(source, &[], &[unresolved("x")]);
            assert_eq!(
                outline(&doc),
                "list(list_item(paragraph list(list_item(paragraph))) \
                 list_item(paragraph)) paragraph",
                "blocks for {source:?}"
            );
        }
    }

    #[test]
    fn attached_by_a_list_continuation() {
        // The line is the item's, and decorates nothing there.
        for source in [
            "a:: b\n+\n[#x]\nc:: d",
            "a:: b\n+\n[[]]\nc:: d",
            "a:: b\n+\n[#x]\n\nc:: d",
            "a:: b\n+\n[[x]]\n\n\nc:: d",
        ] {
            let doc = assert_catalog(source, &[], &[]);
            assert_eq!(
                outline(&doc),
                "list(list_item(paragraph) list_item(paragraph))",
                "blocks for {source:?}"
            );
        }
    }

    #[test]
    fn below_a_title_line() {
        // The title line is the previous item's, so it is not the title of the
        // new list. With no attribute line below it, it doesn't end the list.
        for source in [
            "a:: b\n+\n====\ne\n====\n.T\n[[x]]\nc:: d",
            "a:: b\n+\n====\ne\n====\n.T\n[[x]]\n\nc:: d",
        ] {
            let doc = assert_catalog(source, &["x"], &[]);
            let lists: Vec<&Block> = doc.child_blocks().collect();
            assert_eq!(lists.len(), 2, "lists for {source:?}");
            assert_eq!(lists[1].title(), None, "title for {source:?}");
        }

        for source in [
            "a:: b\n+\n====\ne\n====\n.T\nc:: d",
            "a:: b\n+\n====\ne\n====\n.T\n\nc:: d",
        ] {
            let doc = Parser::default().parse(source);
            assert_eq!(doc.child_blocks().count(), 1, "lists for {source:?}");
        }
    }
}

/// Where this crate does not yet match Asciidoctor. The value pinned here is
/// the crate's own, not Asciidoctor's, so that a change to it shows.
mod known_gap {
    use super::*;

    #[test]
    fn block_anchor_line_in_a_literal_paragraphs_lines() {
        // Asciidoctor reads every line from an attached literal paragraph to
        // the next blank line into the item, so the example block (and the
        // attribute list above it) is the item's too. It catalogs `q` and `s`.
        // This crate ends the list at the example block, and drops `[#s]`.
        assert_catalog(
            "- h\n+\n[[q,Q]]\n  lit\ny z\n[#s]\n====\ne\n====\n\n<<s>>",
            &["q"],
            &[unresolved("s")],
        );
    }

    #[test]
    fn block_anchor_line_above_a_list_continuation_below_a_nested_description_list() {
        // Asciidoctor keeps a list continuation in a nested list as a line of
        // text, so the anchor above it decorates a paragraph made of that `+`:
        // it catalogs `p` and `q`.
        assert_catalog(
            "- h\nt:: d\n[[p,Other]]\n+\n[[q,Q]]\n\n<<p>>",
            &["q"],
            &[unresolved("p")],
        );
    }

    #[test]
    fn block_anchor_line_two_blank_lines_above_a_literal_paragraph() {
        // Asciidoctor reads the literal paragraph into the item, below any
        // number of blank lines: `list(list_item(paragraph paragraph#x))
        // paragraph`. This crate leaves it below the list, though the anchor
        // decorates it there too, so `x` is cataloged all the same.
        let doc = assert_catalog("* a\nb\n[[x]]\n\n\n  lit\n\n<<x>>", &["x"], &[]);
        assert_eq!(
            outline(&doc),
            "list(list_item(paragraph)) paragraph#x paragraph"
        );
    }

    #[test]
    fn attribute_line_two_blank_lines_below_a_term_with_no_text() {
        // Asciidoctor takes the first line below two or more blank lines as
        // the term's text, whatever it is, so the attribute line is the term's
        // and decorates nothing: there is one list. (Below one blank line, it
        // ends the list there too.)
        let doc = assert_catalog("a::\n\n\n[#x]\nc:: d\n\n<<x>>", &["x"], &[]);
        assert_eq!(
            outline(&doc),
            "list(list_item) list#x(list_item(paragraph)) paragraph"
        );
    }
}
