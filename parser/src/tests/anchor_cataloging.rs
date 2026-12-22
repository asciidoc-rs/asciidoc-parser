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
        for source in [
            ":a: [[x,Wrong]]v\n\nb {a} [[x,Right]]\n\n<<x>>",
            ":a: [[x,Wrong]]v\n\nb [[x,Right]] {a}\n\n<<x>>",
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
/// their indent, or a CRLF source, and a content of one line that lost its
/// indent or whose source runs on over a comment line below it. Its lines
/// still line up with its source's, and its nodes are located on the source
/// line each was read from, so its anchors are matched to the ones its text
/// spells by where they are written, as a verbatim text's are.
mod text_not_verbatim {
    use super::*;

    #[test]
    fn repeated_anchor() {
        for source in [
            "a [[x]]\n// c\nb [[x]]",
            // In one line.
            "[normal]\n  a [[x]] b [[x]]",
            "a [[x]] b [[x]]\n// c",
        ] {
            assert_catalog(source, &["x"], &[duplicate("x")]);
        }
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
    fn reference_ahead_of_the_same_anchor_in_one_line() {
        // So it is in a text of a single line, which lines up with its source
        // as well: the reference's anchor is located at the reference, and the
        // one cataloged is the one written out.
        for source in [
            // A comment line below the line, which its source runs on over.
            ":a: [[x,Wrong]]v\n\na {a} [[x,Right]]\n// c\n\n<<x>>",
            ":a: [[x,Wrong]]v\r\n\r\na {a} [[x,Right]]\r\n// c\r\n\r\n<<x>>",
            ":a: [[x,Wrong]]v\n\nNOTE: a {a} [[x,Right]]\n// c\n\n<<x>>",
            // A line that lost its indent.
            ":a: [[x,Wrong]]v\n\n[normal]\n  a {a} [[x,Right]]\n\n<<x>>",
            // Behind special characters, or inside a span.
            ":a: [[x,Wrong]]v\n\n[normal]\n  a < {a} & [[x,Right]]\n\n<<x>>",
            ":a: [[x,Wrong]]v\n\n[normal]\n  *a {a}* [[x,Right]]\n\n<<x>>",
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

/// A content whose text is not its source's lines at all: a table cell that an
/// escaped separator (`\|`) was unescaped in. Its anchors are located only at
/// the whole content, so they are matched to the ones its text spells by id,
/// in order. A cell catalogs only the anchor that leads its source, which is
/// the first one its text spells.
mod text_not_lined_up {
    use super::*;

    #[test]
    fn leading_anchor_beside_the_same_id_after_an_escaped_separator() {
        let doc = assert_catalog("|===\n|[[x]]a \\| [[x]]b\n|===\n\n<<x>>", &["x"], &[]);
        assert_renders(&doc, &["x", "x"]);

        let doc = assert_catalog(
            "|===\n|[[x,First]]a \\| [[x,Second]]b\n|===\n\n<<x>>",
            &["x"],
            &[],
        );
        assert_eq!(reftext(&doc, "x"), Some("First"));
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
