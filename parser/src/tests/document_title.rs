//! What names the document: the text of a reference to it (`<<#>>`), and the
//! `doctitle` that an AsciiDoc table cell takes from it.
//!
//! Asciidoctor's `Document#doctitle` returns the `title` attribute while it is
//! set, then the title in the header, then the title of the first section. The
//! `title` attribute comes and goes: it is set from the header until the body
//! is converted, and again from each entry in the body on.
//!
//! Every expected output here was checked against Asciidoctor 2.0.26, with
//! embedded output, unless a comment says otherwise.

use crate::{
    Document, Parser,
    blocks::{Block, FindBlocks, IsBlock, TableCellContent},
    parser::{
        CatalogResolver, DerivedReference, HtmlInlineRenderer, ModificationContext,
        ReferenceResolver, ResolutionContext, ResolvedReference,
    },
};

/// Every heading (as `id: title`), block title and text in the document that
/// `source` holds, in document order, table cells included.
fn outline(source: &str) -> Vec<String> {
    outline_of(&Parser::default().parse(source))
}

fn outline_of(doc: &Document) -> Vec<String> {
    let mut out = vec![];
    for block in doc.child_blocks() {
        walk(block, &mut out);
    }

    for footnote in doc.catalog().footnotes() {
        out.push(footnote.text.to_string());
    }

    out
}

fn walk(block: &Block<'_>, out: &mut Vec<String>) {
    if let Block::Section(section) = block {
        out.push(format!(
            "{}: {}",
            section.id().unwrap_or("(none)"),
            section.section_title()
        ));
    }

    out.extend(block.title().map(str::to_string));
    out.extend(block.rendered_content().map(str::to_string));

    if let Block::Table(table) = block {
        for cell in table.cells() {
            match cell.content() {
                TableCellContent::Simple(content) => out.push(content.rendered().to_string()),
                TableCellContent::AsciiDoc(cell) => {
                    for block in cell.blocks() {
                        walk(block, out);
                    }
                }
            }
        }
    }

    for child in block.child_blocks() {
        walk(child, out);
    }
}

#[test]
fn a_document_without_a_title_is_named_by_its_first_section() {
    // Issue #1767. The first section is the first one that is a child of the
    // document, wherever the reference is, and whether or not it has an ID.
    for (source, expected) in [
        (
            "== First *Section*\n\n<<#>>",
            &[
                "_first_section: First <strong>Section</strong>",
                r##"<a href="#">First <strong>Section</strong></a>"##,
            ][..],
        ),
        (
            ".Block title\n= T\n\nbody <<#>>",
            &["_t: T", "Block title", r##"body <a href="#">T</a>"##][..],
        ),
        (
            "<<#>>\n\n== First",
            &[r##"<a href="#">First</a>"##, "_first: First"][..],
        ),
        (
            "[discrete]\n= Disc\n\nx <<#>>\n\n== Real",
            &["_disc: Disc", r##"x <a href="#">Real</a>"##, "_real: Real"][..],
        ),
        (
            "[discrete]\n== Disc\n\nx <<#>>",
            &["_disc: Disc", r##"x <a href="#">[^top]</a>"##][..],
        ),
        (
            "== First https://example.org[link] _it_\n\nx <<#>>",
            &[
                r#"_first_link_it: First <a href="https://example.org">link</a> <em>it</em>"#,
                r##"x <a href="#">First link <em>it</em></a>"##,
            ][..],
        ),
        (
            "[reftext=Ref]\n== First\n\nx <<#>>",
            &["_first: First", r##"x <a href="#">First</a>"##][..],
        ),
        (
            ":reftext: R\n\n== First\n\nx <<#>>",
            &["_first: First", r##"x <a href="#">R</a>"##][..],
        ),
        (
            "== {empty}\n\nx <<#>>",
            &[": ", r##"x <a href="#"></a>"##][..],
        ),
        ("x <<#>>", &[r##"x <a href="#">[^top]</a>"##][..]),
        (
            "xref:#[] xref:#[t] <<#,>>\n\n== First",
            &[
                r##"<a href="#">First</a> <a href="#">t</a> <a href="#">First</a>"##,
                "_first: First",
            ][..],
        ),
        (
            "[appendix]\n== App\n\nx <<#>>",
            &["_app: App", r##"x <a href="#">App</a>"##][..],
        ),
        (
            ":!sectids:\n\n== First\n\nx <<#>>\n\n== Second <<#>>\n\nx <<#>>",
            &[
                "(none): First",
                r##"x <a href="#">First</a>"##,
                r##"(none): Second <a href="#">First</a>"##,
                r##"x <a href="#">First</a>"##,
            ][..],
        ),
        (
            "[#a]\n== First\n\n[#a]\n== Second\n\nx <<#>>",
            &["a: First", "a: Second", r##"x <a href="#">First</a>"##][..],
        ),
        (
            ":leveloffset: 1\n\n= First\n\nx <<#>>",
            &["_first: First", r##"x <a href="#">First</a>"##][..],
        ),
        (
            "para\n\n= Lvl0\n\nx <<#>>",
            &["para", "_lvl0: Lvl0", r##"x <a href="#">Lvl0</a>"##][..],
        ),
        (
            "====\nx <<#>>\n\n* a\n+\n--\nb <<#>>\n--\n====\n\n== First *b* `c`",
            &[
                r##"x <a href="#">First <strong>b</strong> <code>c</code></a>"##,
                "a",
                r##"b <a href="#">First <strong>b</strong> <code>c</code></a>"##,
                "_first_b_c: First <strong>b</strong> <code>c</code>",
            ][..],
        ),
        (
            "== First \"`q`\" & <x> (C)\n\n<<#>>\n\n== Second <<#>>",
            &[
                "_first_q_x: First &#8220;q&#8221; &amp; &lt;x&gt; &#169;",
                r##"<a href="#">First &#8220;q&#8221; &amp; &lt;x&gt; &#169;</a>"##,
                r##"_second_first_q_x: Second <a href="#">First &#8220;q&#8221; &amp; &lt;x&gt; &#169;</a>"##,
            ][..],
        ),
    ] {
        assert_eq!(outline(source), expected, "source: {source:?}");
    }
}

#[test]
fn a_first_section_names_the_document_in_every_kind_of_content() {
    // In a list, a cell, a block title, a footnote or a Markdown quote. A
    // cell's own section or title does not count.
    for (source, expected) in [
        (
            "== First\n\n|===\na|x <<#>> {doctitle}\n\n== CellSec <<#>>\n|===",
            &[
                "_first: First",
                r##"x <a href="#">First</a> {doctitle}"##,
                r##"_cellsec_top: CellSec <a href="#">[^top]</a>"##,
            ][..],
        ),
        (
            "|===\na|== CellSec\n\n<<#>>\n|===",
            &["_cellsec: CellSec", r##"<a href="#">[^top]</a>"##][..],
        ),
        (
            "|===\na|= CellT\n\n<<#>>\n|===\n\n== First",
            &[r##"<a href="#">First</a>"##, "_first: First"][..],
        ),
        (
            "* a <<#>>\n\n|===\n|c <<#>>\n|===\n\n.T <<#>>\n----\nx\n----\n\n== First",
            &[
                r##"a <a href="#">First</a>"##,
                r##"c <a href="#">First</a>"##,
                r##"T <a href="#">First</a>"##,
                "x",
                "_first: First",
            ][..],
        ),
        (
            "> x <<#>>\n\n== First",
            &[r##"x <a href="#">First</a>"##, "_first: First"][..],
        ),
        (
            "[format=csv,cols=\"1a,1\"]\n|===\nx{doctitle}x <<#>>,y <<#>>\n|===\n\n== First",
            &[
                r##"x{doctitle}x <a href="#">First</a>"##,
                r##"y <a href="#">First</a>"##,
                "_first: First",
            ][..],
        ),
        (
            "|===\na|== InCell\n\nx <<#>>\n|===\n\ny <<#>>",
            &[
                "_incell: InCell",
                r##"x <a href="#">[^top]</a>"##,
                r##"y <a href="#">[^top]</a>"##,
            ][..],
        ),
        (
            "a <<#>>:: b <<#>>\n\n== First",
            &[r##"b <a href="#">First</a>"##, "_first: First"][..],
        ),
        (
            "x footnote:[see <<#>>]\n\n== First",
            &[
                r##"x <sup class="footnote">[<a id="_footnoteref_1" class="footnote" href="#_footnotedef_1" title="View footnote.">1</a>]</sup>"##,
                "_first: First",
                r##"see <a href="#">First</a>"##,
            ][..],
        ),
    ] {
        assert_eq!(outline(source), expected, "source: {source:?}");
    }
}

#[test]
fn a_first_section_that_holds_a_reference_is_shown_as_converted() {
    // The title of the first section is converted once, for whatever needs it
    // first: its own heading, or a reference in link text, where every
    // reference in it shows its target in brackets.
    for (source, expected) in [
        (
            "[#a]\n== First <<#>>\n\nx <<#>> <<a>>",
            &[
                r##"a: First <a href="#">First [^top]</a>"##,
                r##"x <a href="#">First First [^top]</a> <a href="#a">First First [^top]</a>"##,
            ][..],
        ),
        (
            "[#a]\n== First <<z>>\n\nx <<#>>\n\n[#z]\n== Zed",
            &[
                r##"a: First <a href="#z">Zed</a>"##,
                r##"x <a href="#">First Zed</a>"##,
                "z: Zed",
            ][..],
        ),
        (
            "x <<#>>\n\n[#a]\n== First <<z>>\n\ny <<#>>\n\n[#z]\n== Zed",
            &[
                r##"x <a href="#">First [z]</a>"##,
                r##"a: First <a href="#z">[z]</a>"##,
                r##"y <a href="#">First [z]</a>"##,
                "z: Zed",
            ][..],
        ),
        (
            "[#a]\n== First <<b>>\n\n[#b]\n== Second <<#>>\n\nx <<#>> <<a>> <<b>>",
            &[
                r##"a: First <a href="#b">Second [^top]</a>"##,
                r##"b: Second <a href="#">[^top]</a>"##,
                r##"x <a href="#">First Second [^top]</a> <a href="#a">First Second [^top]</a> <a href="#b">Second [^top]</a>"##,
            ][..],
        ),
        (
            "x <<b>>\n\n[#a]\n== First <<b>>\n\n[#b]\n== Second <<#>>\n\nx <<#>> <<a>> <<b>>",
            &[
                r##"x <a href="#b">Second [^top]</a>"##,
                r##"a: First <a href="#b">Second [^top]</a>"##,
                r##"b: Second <a href="#">[^top]</a>"##,
                r##"x <a href="#">First Second [^top]</a> <a href="#a">First Second [^top]</a> <a href="#b">Second [^top]</a>"##,
            ][..],
        ),
        (
            "[#a]\n== First xref:other.adoc[]\n\nx <<#>>\n\n== Second <<#>>",
            &[
                r#"a: First <a href="other.html">other.html</a>"#,
                r##"x <a href="#">First other.html</a>"##,
                r##"_second_first_other_html: Second <a href="#">First other.html</a>"##,
            ][..],
        ),
        (
            "[#a,reftext=R]\n== First xref:other.adoc[]\n\n== Second <<#>>",
            &[
                r#"a: First <a href="other.html">other.html</a>"#,
                r##"_second_first_other_html: Second <a href="#">First other.html</a>"##,
            ][..],
        ),
        (
            "[#a,reftext=R]\n== First <<z>>\n\n== Second <<#>>\n\nx <<#>>\n\n[#z]\n== Z",
            &[
                r##"a: First <a href="#z">[z]</a>"##,
                r##"_second_first_z: Second <a href="#">First [z]</a>"##,
                r##"x <a href="#">First [z]</a>"##,
                "z: Z",
            ][..],
        ),
        (
            "[#a]\n== First <<a>>\n\nx <<#>> <<a>>",
            &[
                r##"a: First <a href="#a">First [a]</a>"##,
                r##"x <a href="#">First First [a]</a> <a href="#a">First First [a]</a>"##,
            ][..],
        ),
        (
            "[#a]\n== First <<b>>\n\n[#b]\n== Second <<a>> <<#>>\n\nx <<#>>",
            &[
                r##"a: First <a href="#b">Second [a] [^top]</a>"##,
                r##"b: Second <a href="#a">[a]</a> <a href="#">[^top]</a>"##,
                r##"x <a href="#">First Second [a] [^top]</a>"##,
            ][..],
        ),
        (
            ":toc: macro\n\n[#a]\n== First <<z>>\n\ntoc::[]\n\nx <<#>>\n\n[#z]\n== Z <<#>>",
            &[
                r##"a: First <a href="#z">Z [^top]</a>"##,
                r##"x <a href="#">First Z [^top]</a>"##,
                r##"z: Z <a href="#">[^top]</a>"##,
            ][..],
        ),
    ] {
        assert_eq!(outline(source), expected, "source: {source:?}");
    }
}

#[test]
fn a_first_section_converted_for_its_id_is_shown_as_converted_then() {
    // The first section's title is converted to generate its ID, whether or
    // not a `reftext` gives a reference to that ID other text.
    let block = "[[b]]\n.Block\npara\n\n";
    let with_block = |lines: &[&str]| {
        let mut all = vec!["Block".to_string(), "para".to_string()];
        all.extend(lines.iter().map(|line| line.to_string()));
        all
    };

    for (source, expected) in [
        (
            format!("{block}[reftext=R]\n== First <<b>>\n\n== Then <<#>>\n\ny <<#>>"),
            with_block(&[
                r##"_first_block: First <a href="#b">Block</a>"##,
                r##"_then_first_block: Then <a href="#">First Block</a>"##,
                r##"y <a href="#">First Block</a>"##,
            ]),
        ),
        (
            format!("y <<#>>\n\n{block}[reftext=R]\n== First <<b>>"),
            [r##"y <a href="#">First Block</a>"##.to_string()]
                .into_iter()
                .chain(with_block(&[
                    r##"_first_block: First <a href="#b">Block</a>"##,
                ]))
                .collect(),
        ),
        // An explicit ID that repeats the generated one is another heading's.
        (
            format!(
                "{block}== First <<b>>\n\n[#_first_block,reftext=Q]\n== Dup <<b>>\n\nz <<_first_block>> <<#>>"
            ),
            with_block(&[
                r##"_first_block: First <a href="#b">Block</a>"##,
                r##"_first_block: Dup <a href="#b">Block</a>"##,
                r##"z <a href="#_first_block">First Block</a> <a href="#">First Block</a>"##,
            ]),
        ),
        // A target parsed later was in brackets then, and stays so once a
        // heading's ID needs the title.
        (
            "[reftext=R]\n== First <<z>>\n\n[#z]\n== Zero\n\n== Then <<#>>\n\n== More <<#>>\n\ny <<#>>"
                .to_string(),
            vec![
                r##"_first_z: First <a href="#z">[z]</a>"##.to_string(),
                "z: Zero".to_string(),
                r##"_then_first_z: Then <a href="#">First [z]</a>"##.to_string(),
                r##"_more_first_z: More <a href="#">First [z]</a>"##.to_string(),
                r##"y <a href="#">First [z]</a>"##.to_string(),
            ],
        ),
    ] {
        assert_eq!(outline(&source), expected, "{source}");
    }
}

#[test]
fn a_generated_id_sees_only_a_first_section_that_is_complete() {
    // A heading whose ID is generated is converted while the document is
    // parsed. The first section joins the document only when all of it has been
    // parsed, so the headings in it have no title to show.
    for (source, expected) in [
        (
            "== First <<#>>",
            &[r##"_first_top: First <a href="#">[^top]</a>"##][..],
        ),
        (
            "== First\n\n=== Sub <<#>>\n\n== Second <<#>>\n\nx <<#>>",
            &[
                "_first: First",
                r##"_sub_top: Sub <a href="#">[^top]</a>"##,
                r##"_second_first: Second <a href="#">First</a>"##,
                r##"x <a href="#">First</a>"##,
            ][..],
        ),
        (
            "[#a]\n== First\n\n[#b]\n=== Sub <<#>>\n\n[#c]\n== Second <<#>>",
            &[
                "a: First",
                r##"b: Sub <a href="#">First</a>"##,
                r##"c: Second <a href="#">First</a>"##,
            ][..],
        ),
        (
            "[#a]\n== First <<z>>\n\n== Second <<#>>\n\nx <<#>>\n\n[#z]\n== Zed",
            &[
                r##"a: First <a href="#z">[z]</a>"##,
                r##"_second_first_z: Second <a href="#">First [z]</a>"##,
                r##"x <a href="#">First [z]</a>"##,
                "z: Zed",
            ][..],
        ),
        (
            "== First\n\n== Second <<#>>\n\n=== Third <<#>>\n\ny <<_second_first>>",
            &[
                "_first: First",
                r##"_second_first: Second <a href="#">First</a>"##,
                r##"_third_first: Third <a href="#">First</a>"##,
                r##"y <a href="#_second_first">Second First</a>"##,
            ][..],
        ),
        (
            "== First\n\nx\n\n[discrete]\n== Disc <<#>>\n\n== Second\n\n[discrete]\n== Disc2 <<#>>",
            &[
                "_first: First",
                "x",
                r##"_disc_top: Disc <a href="#">[^top]</a>"##,
                "_second: Second",
                r##"_disc2_first: Disc2 <a href="#">First</a>"##,
            ][..],
        ),
        (
            "== First <<z>>\n\n== Second <<#>>\n\nx <<#>>\n\n[#z]\n== Z",
            &[
                r##"_first_z: First <a href="#z">[z]</a>"##,
                r##"_second_first_z: Second <a href="#">First [z]</a>"##,
                r##"x <a href="#">First [z]</a>"##,
                "z: Z",
            ][..],
        ),
        (
            "== First\n\n[reftext=R]\n== Second <<#>>\n\n=== Third <<#>>",
            &[
                "_first: First",
                r##"_second_first: Second <a href="#">First</a>"##,
                r##"_third_first: Third <a href="#">First</a>"##,
            ][..],
        ),
        (
            "[reftext=R]\n== First <<#>>\n\nx <<#>>",
            &[
                r##"_first_top: First <a href="#">[^top]</a>"##,
                r##"x <a href="#">First [^top]</a>"##,
            ][..],
        ),
        (
            "== First\n\n|===\na|== C <<#>>\n|===\n\n== Second\n\n|===\na|== C <<#>>\n\n[#q]\n== Q <<#>>\n|===",
            &[
                "_first: First",
                r##"_c_top: C <a href="#">[^top]</a>"##,
                "_second: Second",
                r##"_c_first: C <a href="#">First</a>"##,
                r##"q: Q <a href="#">First</a>"##,
            ][..],
        ),
        (
            "[discrete#d]\n== D <<#>>\n\n== First\n\n[discrete#e]\n== E <<#>>",
            &[
                r##"d: D <a href="#">First</a>"##,
                "_first: First",
                r##"e: E <a href="#">First</a>"##,
            ][..],
        ),
        (
            "[#q]\n== Q {empty}<<#>>\n\n=== S <<#>>\n\n[#z]\n== Z {empty}<<#>>\n\nx <<#>>",
            &[
                r##"q: Q <a href="#">[^top]</a>"##,
                r##"_s_top: S <a href="#">[^top]</a>"##,
                r##"z: Z <a href="#">Q [^top]</a>"##,
                r##"x <a href="#">Q [^top]</a>"##,
            ][..],
        ),
    ] {
        assert_eq!(outline(source), expected, "source: {source:?}");
    }
}

#[test]
fn the_title_attribute_names_the_document_in_the_body() {
    // Issue #1768. An entry in the body puts the attribute in force from there
    // on, and unsetting it brings the document's own title back. An empty value
    // is a title too. The value is shown as it is, without its anchors.
    for (source, expected) in [
        (
            "= T\n\n:title: Body\n\n<<#>>",
            &[r##"<a href="#">Body</a>"##][..],
        ),
        (
            "= T\n\n:title: Body\n\n<<#>>\n\n:!title:\n\n<<#>>\n\n== S <<#>>\n\n:title: B2\n\n== S2 <<#>>\n\n<<#>>",
            &[
                r##"<a href="#">Body</a>"##,
                r##"<a href="#">T</a>"##,
                r##"_s_t: S <a href="#">T</a>"##,
                r##"_s2_b2: S2 <a href="#">B2</a>"##,
                r##"<a href="#">B2</a>"##,
            ][..],
        ),
        (
            "= T\n\n:title:\n\n<<#>>\n\n== S <<#>>",
            &[r##"<a href="#"></a>"##, r##"_s: S <a href="#"></a>"##][..],
        ),
        (
            "= T\n\n:title: *Body* & <x> {empty}y\n\n<<#>>\n\n== S <<#>>",
            &[
                r##"<a href="#">*Body* &amp; &lt;x&gt; y</a>"##,
                r##"_s_body_x_y: S <a href="#">*Body* &amp; &lt;x&gt; y</a>"##,
            ][..],
        ),
        (
            "= T\n\n:title: pass:q,m[*B* https://a.org[l]]\n\n<<#>>\n\n== S <<#>>",
            &[
                r##"<a href="#"><strong>B</strong> l</a>"##,
                r##"_s_b_l: S <a href="#"><strong>B</strong> l</a>"##,
            ][..],
        ),
        (
            "= T\n\n:title: B\n\n.BT <<#>>\n* l <<#>>\n+\nx footnote:[<<#>>]\n\n:!title:\n\n[quote]\n<<#>>",
            &[
                r##"BT <a href="#">B</a>"##,
                r##"l <a href="#">B</a>"##,
                r##"x <sup class="footnote">[<a id="_footnoteref_1" class="footnote" href="#_footnotedef_1" title="View footnote.">1</a>]</sup>"##,
                r##"<a href="#">T</a>"##,
                r##"<a href="#">B</a>"##,
            ][..],
        ),
        (
            "para\n\n:title: Body\n\nx <<#>>\n\n:!title:\n\nx <<#>>\n\n== First\n\nx <<#>>",
            &[
                "para",
                r##"x <a href="#">Body</a>"##,
                r##"x <a href="#">First</a>"##,
                "_first: First",
                r##"x <a href="#">First</a>"##,
            ][..],
        ),
        (
            "= T <<#>>\n\n:title: H\n\nx <<#>>\n\n== S <<#>>",
            &[r##"x <a href="#">H</a>"##, r##"_s_h: S <a href="#">H</a>"##][..],
        ),
        (
            "xref:#[] <<#>>\n\n:title: Z\n\nxref:#[] <<#>>\n\n== First",
            &[
                r##"<a href="#">First</a> <a href="#">First</a>"##,
                r##"<a href="#">Z</a> <a href="#">Z</a>"##,
                "_first: First",
            ][..],
        ),
    ] {
        assert_eq!(outline(source), expected, "source: {source:?}");
    }
}

#[test]
fn the_title_attribute_from_the_header_is_gone_in_the_body() {
    // Asciidoctor deletes the attribute just before it converts the body.
    for (source, expected) in [
        (":title: Ti\n\n<<#>>", &[r##"<a href="#">[^top]</a>"##][..]),
        (
            "= T\n:title: H\n\n[#a]\n== S <<#>>\n\nx <<a>>",
            &[r##"a: S <a href="#">T</a>"##, r##"x <a href="#a">S T</a>"##][..],
        ),
        (
            "= T\n:reftext: R\n:title: H\n\n<<#>>\n\n== S <<#>>",
            &[r##"<a href="#">R</a>"##, r##"_s_r: S <a href="#">R</a>"##][..],
        ),
        (
            "= T\n:title: H\n\npre <<#>>\n\n== S <<#>>\n\n[[x]]para <<x>>",
            &[
                r##"pre <a href="#">T</a>"##,
                r##"_s_h: S <a href="#">H</a>"##,
                r##"<a id="x"></a>para <a href="#x">[x]</a>"##,
            ][..],
        ),
    ] {
        assert_eq!(outline(source), expected, "source: {source:?}");
    }
}

#[test]
fn a_heading_converted_during_the_parse_sees_the_title_attribute() {
    // The header's value is still set while the document is parsed, until an
    // entry in the body changes it. That is when a heading is converted whose
    // ID is generated, or that has an ID and a `{` in it, and likewise the
    // title of a block with an ID.
    for (source, expected) in [
        (
            "= Doc\n:title: Over\n\n== Intro <<#>>\n\nx <<#>>",
            &[
                r##"_intro_over: Intro <a href="#">Over</a>"##,
                r##"x <a href="#">Doc</a>"##,
            ][..],
        ),
        (
            ":title: Ti\n\n<<#>>\n\n== Sec <<#>>\n\n<<#>>",
            &[
                r##"<a href="#">Sec Ti</a>"##,
                r##"_sec_ti: Sec <a href="#">Ti</a>"##,
                r##"<a href="#">Sec Ti</a>"##,
            ][..],
        ),
        (
            "= T\n:title: H\n\n== S <<#>>\n\n:!title:\n\n== S2 <<#>>",
            &[
                r##"_s_h: S <a href="#">H</a>"##,
                r##"_s2_t: S2 <a href="#">T</a>"##,
            ][..],
        ),
        (
            "= T\n:title:\n\n<<#>>\n\n== S <<#>>\n\n|===\na|x{doctitle}x <<#>>\n|===",
            &[
                r##"<a href="#">T</a>"##,
                r##"_s: S <a href="#"></a>"##,
                r##"xx <a href="#">T</a>"##,
            ][..],
        ),
        (
            "= T\n:title: H\n\n{title}\n\n== S {title}\n\nx {title}",
            &["{title}", "_s_h: S H", "x {title}"][..],
        ),
        (
            "= T\n:title: H\n\n[discrete]\n== S <<#>>\n\nx",
            &[r##"_s_h: S <a href="#">H</a>"##, "x"][..],
        ),
        (
            "[#d]\n= T <<z>>\n:title: H\n\n== S <<d>>\n\n:!title:\n\n== S2 <<d>> <<#>>\n\nx <<d>> <<#>>\n\n[#z]\n== Z",
            &[
                r##"_s_h: S <a href="#d">H</a>"##,
                r##"_s2_t_z_t_z: S2 <a href="#d">T [z]</a> <a href="#">T [z]</a>"##,
                r##"x <a href="#d">T [z]</a> <a href="#">T [z]</a>"##,
                "z: Z",
            ][..],
        ),
        (
            "para\n\n:title: B\n\n== First <<#>>\n\n:!title:\n\n== Second <<#>>",
            &[
                "para",
                r##"_first_b: First <a href="#">B</a>"##,
                r##"_second_first_b: Second <a href="#">First B</a>"##,
            ][..],
        ),
        (
            "= T\n:Title: H\n\n== S <<#>>\n\n:TITLE: B\n\n<<#>>",
            &[r##"_s_h: S <a href="#">H</a>"##, r##"<a href="#">B</a>"##][..],
        ),
        (
            "= T\n:title: H\n\n[bibliography]\n== Refs <<#>>\n\n* [[[r,<<#>>]]] x",
            &[
                r##"_refs_h: Refs <a href="#">H</a>"##,
                r##"<a id="r"></a>[<a href="#">T</a>] x"##,
            ][..],
        ),
        (
            "= T\n:title: H\n\n[#q]\n== Q <<#>> {title}\n\n== R {title}",
            &[r##"q: Q <a href="#">H</a> H"##, "_r_h: R H"][..],
        ),
        (
            "= T\n:title: H\n\n[discrete#d]\n== D <<#>>",
            &[r##"d: D <a href="#">T</a>"##][..],
        ),
        (
            "= T\n:title: H\n\n[#x]\n.BT {title} <<#>>\npara\n\n.BT {title} <<#>>\npara\n\n[#y]\n.BT <<#>>\npara",
            &[
                r##"BT H <a href="#">H</a>"##,
                "para",
                r##"BT {title} <a href="#">T</a>"##,
                "para",
                r##"BT <a href="#">T</a>"##,
                "para",
            ][..],
        ),
        (
            "= T\n:title: H\n:!sectids:\n\n== D {title} <<#>>",
            &[r##"(none): D {title} <a href="#">T</a>"##][..],
        ),
        (
            "= T\n:title: H\n\n== D {title} <<#>> [[d]]\n\n== E <<#>> [[e]]",
            &[
                r##"d: D H <a href="#">H</a>"##,
                r##"e: E <a href="#">T</a>"##,
            ][..],
        ),
        (
            "= T\n:title: H\n\n[discrete#d]\n== D <<#>> {title}\n\n[#c]\n.BT {title}\n== C",
            &[r##"d: D <a href="#">H</a> H"##, "c: C"][..],
        ),
    ] {
        assert_eq!(outline(source), expected, "source: {source:?}");
    }
}

#[test]
fn a_heading_in_the_table_of_contents_sees_the_header_title_attribute() {
    // An automatically placed table of contents is converted after the parse,
    // when the attributes are as the header left them, and before the body.
    for (source, expected) in [
        (
            ":toc:\n\n[#a]\n== First <<#>>\n\n[#b]\n== Second <<#>>",
            &[
                r##"a: First <a href="#">First [^top]</a>"##,
                r##"b: Second <a href="#">First First [^top]</a>"##,
            ][..],
        ),
        (
            "= T\n:title: H\n:toc:\n\n[#a]\n== S <<#>>\n\nx <<a>>",
            &[r##"a: S <a href="#">H</a>"##, r##"x <a href="#a">S H</a>"##][..],
        ),
        (
            "= T\n:toc:\n\n:title: Body\n\n[#a]\n== S <<#>>\n\n== S2 <<#>>",
            &[
                r##"a: S <a href="#">T</a>"##,
                r##"_s2_body: S2 <a href="#">Body</a>"##,
            ][..],
        ),
        (
            "= T\n:title: H\n:toc:\n\n[#a]\n== A <<#>>\n\n[#b]\n=== B <<#>>\n\n[#c]\n==== C <<#>>",
            &[
                r##"a: A <a href="#">H</a>"##,
                r##"b: B <a href="#">H</a>"##,
                r##"c: C <a href="#">T</a>"##,
            ][..],
        ),
        (
            "= T\n:toc:\n:toclevels: 1\n\n:title: B\n\n[#a]\n== A <<#>>\n\n[#b]\n=== B <<#>>\n\n[discrete#e]\n== E <<#>>",
            &[
                r##"a: A <a href="#">T</a>"##,
                r##"b: B <a href="#">B</a>"##,
                r##"e: E <a href="#">B</a>"##,
            ][..],
        ),
        (
            "= T\n:toc:\n:title: H\n\n:title: B\n\n[#x]\n== S {title}\n\n[#y]\n== S <<#>>\n\n== S {title} <<#>>",
            &[
                "x: S B",
                r##"y: S <a href="#">H</a>"##,
                r##"_s_b_b: S B <a href="#">B</a>"##,
            ][..],
        ),
    ] {
        assert_eq!(outline(source), expected, "source: {source:?}");
    }
}

#[test]
fn a_reference_by_the_document_id_shows_the_title_attribute() {
    for (source, expected) in [
        (
            "[#d]\n= T\n:title: H\n\nx <<d>>\n\n== S <<d>>\n\n:title: B\n\nx <<d>>\n\n== S <<d>>",
            &[
                r##"x <a href="#d">T</a>"##,
                r##"_s_h: S <a href="#d">H</a>"##,
                r##"x <a href="#d">B</a>"##,
                r##"_s_b: S <a href="#d">B</a>"##,
            ][..],
        ),
        (
            "= T\n:title: H\n\n[#a]\n== A <<#>>\n\n== B <<a>>\n\nx <<a>> <<#>>",
            &[
                r##"a: A <a href="#">[^top]</a>"##,
                r##"_b_a_top: B <a href="#a">A [^top]</a>"##,
                r##"x <a href="#a">A [^top]</a> <a href="#">T</a>"##,
            ][..],
        ),
    ] {
        assert_eq!(outline(source), expected, "source: {source:?}");
    }
}

#[test]
fn an_attribute_that_spells_the_title_as_parsed_is_not_the_title() {
    // Until the document has been parsed, the title below reads `Doc [later]`,
    // and a reference that shows it follows when it becomes `Doc Later`. A
    // `title` or `reftext` of that same text is literal, and stays.
    let literal = r##"<a href="#d">Doc [later]</a> <a href="#">Doc [later]</a>"##;
    let title = r##"<a href="#d">Doc Later</a> <a href="#">Doc Later</a>"##;
    let later = "later: Later";

    for (source, expected) in [
        (
            "[#d]\n= Doc <<later>>\n\n:title: Doc [later]\n\n<<d>> <<#>>\n\n[#later]\n== Later",
            vec![literal.to_string(), later.to_string()],
        ),
        (
            "[#d]\n= Doc <<later>>\n\n:reftext: Doc [later]\n\n<<d>> <<#>>\n\n[#later]\n== Later",
            vec![literal.to_string(), later.to_string()],
        ),
        (
            "[#d]\n= Doc <<later>>\n:reftext: Doc [later]\n\n<<d>> <<#>>\n\n[#later]\n== Later",
            vec![literal.to_string(), later.to_string()],
        ),
        // In headings, one with a generated ID and one without.
        (
            "[#d]\n= Doc <<later>>\n\n:title: Doc [later]\n\n== A <<d>> <<#>>\n\n[#b]\n== B <<d>> <<#>>\n\n[#later]\n== Later",
            vec![
                format!("_a_doc_later_doc_later: A {literal}"),
                format!("b: B {literal}"),
                later.to_string(),
            ],
        ),
        (
            "[#d]\n= Doc <<later>>\n\n:title: Doc [later]\n\n|===\na|<<d>> <<#>>\n|===\n\nx footnote:[<<d>> <<#>>]\n\n[#later]\n== Later",
            vec![
                literal.to_string(),
                r##"x <sup class="footnote">[<a id="_footnoteref_1" class="footnote" href="#_footnotedef_1" title="View footnote.">1</a>]</sup>"##
                    .to_string(),
                later.to_string(),
                literal.to_string(),
            ],
        ),
        // Without the attribute, the title shows again. This is the text in
        // standalone output, which converts the title before the body.
        (
            "[#d]\n= Doc <<later>>\n\n:title: Doc [later]\n\n<<d>> <<#>>\n\n:!title:\n\n<<d>> <<#>>\n\n[#later]\n== Later",
            vec![literal.to_string(), title.to_string(), later.to_string()],
        ),
        (
            "[#d]\n= Doc <<later>>\n:reftext: Doc [later]\n\n:!reftext:\n\n<<d>> <<#>>\n\n[#later]\n== Later",
            vec![title.to_string(), later.to_string()],
        ),
    ] {
        assert_eq!(outline(source), expected, "{source}");
    }
}

#[test]
fn a_table_cell_inherits_the_title_attribute() {
    // The nested document has no title line, so its `doctitle` comes from the
    // `title` attribute, which it inherits and cannot change. A cell nested in
    // it inherits the attribute in turn.
    for (source, expected) in [
        (
            "= Doc\n:title: Ti\n\n|===\na|x{doctitle}x {title}\n|===",
            &["xTix {title}"][..],
        ),
        (
            "= T\n\n:title: Body\n\n|===\na|x{doctitle}x {title} <<#>>\n|===",
            &[r##"xBodyx {title} <a href="#">Body</a>"##][..],
        ),
        (
            "= T\n:title: H\n\n:!title:\n\n|===\na|x{doctitle}x {title} <<#>>\n|===",
            &[r##"x{doctitle}x {title} <a href="#">T</a>"##][..],
        ),
        (
            "= T\n\n|===\na|:title: C\n\nx{doctitle}x {title} <<#>>\n|===\n\n<<#>>",
            &[
                r##"xCx {title} <a href="#">T</a>"##,
                r##"<a href="#">T</a>"##,
            ][..],
        ),
        (
            "= T\n:title: H\n\n|===\na|:title: C\n\nx{doctitle}x {title} <<#>>\n\n:title: D\n\nx{doctitle}x {title} <<#>>\n|===",
            &[
                r##"xHx {title} <a href="#">T</a>"##,
                r##"xHx {title} <a href="#">T</a>"##,
            ][..],
        ),
        (
            "= T\n:title: H\n\n|===\na|= CT\n\nx{doctitle}x {title} <<#>>\n|===",
            &[r##"xCTx {title} <a href="#">T</a>"##][..],
        ),
        (
            "= T\n:title: H\n\n|===\na|x{doctitle}x\n\n!===\na!y{doctitle}y {title} <<#>>\n!===\n|===",
            &["xHx", r##"yHy {title} <a href="#">T</a>"##][..],
        ),
        (
            "= T\n\n|===\na|:title: C\n\nx{doctitle}x\n\n!===\na!y{doctitle}y {title} <<#>>\n!===\n\n:title: D\n\n!===\na!y{doctitle}y {title} <<#>>\n!===\n|===",
            &[
                "xCx",
                r##"yCy {title} <a href="#">T</a>"##,
                r##"yDy {title} <a href="#">T</a>"##,
            ][..],
        ),
        (
            "= T\n:title: H\n\n|===\na|:x: 1\n\nx{doctitle}x\na|:doctitle: Z\n\nx{doctitle}x\n|===",
            &["xHx", "xZx"][..],
        ),
        (
            "= T\n\n:title: B\n\n:!title:\n\n|===\na|:title: C\n\nx{doctitle}x {title}\n|===",
            &["xCx {title}"][..],
        ),
        (
            "= T\n\n|===\na|:title: C\n\nx{doctitle}x\n\n:title: D\n\n== S {title} <<#>>\na|x{doctitle}x\n\n== S {title} <<#>>\n|===\n\n== S {title} <<#>>",
            &[
                "xCx",
                r##"_s_d_t: S D <a href="#">T</a>"##,
                "x{doctitle}x",
                r##"_s_title_t: S {title} <a href="#">T</a>"##,
                r##"_s_title_t_2: S {title} <a href="#">T</a>"##,
            ][..],
        ),
        (
            ":title: Ti\n:doctitle: D\n\n<<#>>\n\n|===\na|x{doctitle}x\n|===\n\n== S <<#>>",
            &[
                r##"<a href="#">D</a>"##,
                "xTix",
                r##"_s_ti: S <a href="#">Ti</a>"##,
            ][..],
        ),
        (
            "= T\n:title: H\n\n|===\na|ifdef::title[has {title}]\n|===",
            &["has {title}"][..],
        ),
        (
            "= T\n\n:title: B\n\n|===\na|\n!===\na!== N <<#>> {title}\n\nx{doctitle}x <<#>>\n!===\n|===",
            &[
                r##"_n_b_b: N <a href="#">B</a> B"##,
                r##"xBx <a href="#">B</a>"##,
            ][..],
        ),
    ] {
        assert_eq!(outline(source), expected, "source: {source:?}");
    }
}

#[test]
fn a_reference_in_a_table_cell_names_the_outermost_document() {
    // The title is the one that the enclosing document has there: for a heading
    // converted during the parse, the header's value again.
    for (source, expected) in [
        (
            "= T\n:title: H\n\n|===\na|== S <<#>>\n\n[#e]\n== E <<#>> <<_s_h>>\n|===",
            &[
                r##"_s_h: S <a href="#">H</a>"##,
                r##"e: E <a href="#">T</a> <a href="#_s_h">S H</a>"##,
            ][..],
        ),
        (
            "= T\n\n|===\na|a\n\n:title: InCell\n\nb {title} <<#>>\n|===\n\n<<#>>\n\n== S <<#>>",
            &[
                "a",
                r##"b InCell <a href="#">T</a>"##,
                r##"<a href="#">T</a>"##,
                r##"_s_t: S <a href="#">T</a>"##,
            ][..],
        ),
        (
            "|===\na|x{doctitle}x <<#>>\n|===\n\n:title: B\n\n|===\na|x{doctitle}x <<#>>\n|===\n\n== S\n\n|===\na|x{doctitle}x <<#>>\n|===",
            &[
                r##"x{doctitle}x <a href="#">S</a>"##,
                r##"xBx <a href="#">B</a>"##,
                "_s: S",
                r##"xBx <a href="#">B</a>"##,
            ][..],
        ),
        (
            "= T\n:title: H\n\n:title: B\n\n|===\na|:toc:\n\n[#q]\n== Q <<#>> {title}\n|===",
            &[r##"q: Q <a href="#">B</a> B"##][..],
        ),
        (
            "= T\n:title: H\n\n|===\na|[#q]\n== Q <<#>> {title}\n\n== R {title}\n|===",
            &[r##"q: Q <a href="#">H</a> H"##, "_r_h: R H"][..],
        ),
        (
            "= T\n:title: H\n\n|===\na|[#q]\n== Q <<#>> {title}\n|===",
            &[r##"q: Q <a href="#">H</a> H"##][..],
        ),
        (
            "= T\n:title: H\n\np\n\n:title: B\n\n|===\na|[#q]\n== Q <<#>> {title}\n\nx\n|===",
            &["p", r##"q: Q <a href="#">B</a> B"##, "x"][..],
        ),
    ] {
        assert_eq!(outline(source), expected, "source: {source:?}");
    }
}

#[test]
fn a_title_line_that_resolves_to_nothing_is_an_empty_title() {
    // Issue #1774, item 4.
    for (source, expected) in [
        ("= {empty}\n\n<<#>>", &[r##"<a href="#"></a>"##][..]),
        (
            "[#d]\n= {empty}\n\n<<#>> <<d>> <<d,>>",
            &[r##"<a href="#"></a> <a href="#d"></a> <a href="#d"></a>"##][..],
        ),
        (
            "= {empty}\n\n== S <<#>>\n\n[#b]\n== B <<#>>\n\n|===\na|<<#>>\n|===",
            &[
                r##"_s: S <a href="#"></a>"##,
                r##"b: B <a href="#"></a>"##,
                r##"<a href="#"></a>"##,
            ][..],
        ),
        (
            "[reftext=\"{empty}\"]\n= {empty}\n\n<<#>>",
            &[r##"<a href="#"></a>"##][..],
        ),
        (
            ":doctitle: {empty}\n\n<<#>>\n\n== S",
            &[r##"<a href="#">S</a>"##, "_s: S"][..],
        ),
        (
            "= {empty}\n:title: X\n\n<<#>>\n\n== S <<#>>",
            &[r##"<a href="#"></a>"##, r##"_s_x: S <a href="#">X</a>"##][..],
        ),
        ("= pass:[]\n\n<<#>>", &[r##"<a href="#"></a>"##][..]),
        (
            "[#d]\n= {empty}\n\n== S <<d>>\n\n[#q]\n== Q <<d>>",
            &[
                r##"_s: S <a href="#d"></a>"##,
                r##"q: Q <a href="#d"></a>"##,
            ][..],
        ),
        (
            "[#d]\n= {empty}\n\n:reftext: R\n\n<<d>> <<#>>",
            &[r##"<a href="#d">R</a> <a href="#">R</a>"##][..],
        ),
        (
            ":attribute-missing: drop\n= {nope}\n\n<<#>>\n\n== S",
            &[r##"<a href="#"></a>"##, "_s: S"][..],
        ),
        (
            "[#d]\n= {empty}\n\n:title: B\n\n<<d>> <<#>>\n\n:!title:\n\n<<d>> <<#>>",
            &[
                r##"<a href="#d">B</a> <a href="#">B</a>"##,
                r##"<a href="#d"></a> <a href="#"></a>"##,
            ][..],
        ),
        (
            "= {empty}\n\n|===\na|x{doctitle}x <<#>>\n|===",
            &[r##"x{doctitle}x <a href="#"></a>"##][..],
        ),
    ] {
        assert_eq!(outline(source), expected, "source: {source:?}");
    }
}

#[test]
fn a_title_from_the_api_names_the_document_as_an_entry_does() {
    // Asciidoctor: `attributes: { 'title' => 'API' }`, which no entry can
    // change, and `{ 'title' => 'API@' }`, which one can.
    let source =
        "= T\n\n== S <<#>>\n\n:title: B\n\n<<#>>\n\n== S <<#>>\n\n|===\na|x{doctitle}x\n|===";

    for (context, expected) in [
        (
            ModificationContext::ApiOnly,
            [
                r##"_s_api: S <a href="#">API</a>"##,
                r##"<a href="#">T</a>"##,
                r##"_s_api_2: S <a href="#">API</a>"##,
                "xAPIx",
            ],
        ),
        (
            ModificationContext::Anywhere,
            [
                r##"_s_api: S <a href="#">API</a>"##,
                r##"<a href="#">B</a>"##,
                r##"_s_b: S <a href="#">B</a>"##,
                "xBx",
            ],
        ),
    ] {
        let mut parser = Parser::default().with_intrinsic_attribute("title", "API", context);
        assert_eq!(outline_of(&parser.parse(source)), expected, "{context:?}");
    }
}

#[test]
fn nothing_carries_over_to_the_next_document() {
    let mut parser = Parser::default();
    let _ = parser.parse("= T\n:title: H\n\n== First\n\n|===\na|x\n|===");

    assert_eq!(
        outline_of(&parser.parse("== S <<#>>\n\n|===\na|== C <<#>> {title}\n|===")),
        [
            r##"_s_top: S <a href="#">[^top]</a>"##,
            r##"_c_top_title: C <a href="#">[^top]</a> {title}"##
        ]
    );
}

#[test]
fn doctitle_does_not_fall_back_to_the_first_section() {
    // Deliberately unlike Asciidoctor, where `doctitle` is `First` for the
    // first of these: see `Document::doctitle`.
    let doc = Parser::default().parse("== First\n\n<<#>>");
    assert_eq!(doc.doctitle(), None);
    assert_eq!(doc.doctitle_sanitized(), None);
    assert_eq!(doc.header().title(), None);

    // A title line that resolves to nothing is a title.
    let doc = Parser::default().parse("= {empty}\n\n== First");
    assert_eq!(doc.doctitle(), Some(""));
    assert_eq!(doc.header().title(), Some(""));

    // An entry in the body does not change what the accessor returns.
    let doc = Parser::default().parse("= T\n\n:title: Body\n\n<<#>>");
    assert_eq!(doc.doctitle(), Some("T"));
}

/// Claims each reference to the document as a whole, and no other.
struct ClaimsTheDocument;

impl ReferenceResolver for ClaimsTheDocument {
    fn resolve(&self, context: &ResolutionContext<'_>) -> Option<ResolvedReference> {
        context
            .derived
            .map(|derived| ResolvedReference::new(format!("/en/{}", derived.href), None))
    }
}

#[test]
fn a_resolver_can_claim_a_reference_that_would_show_the_first_section() {
    let mut parser = Parser::default();
    let source = "x <<#>>\n\n[#a]\n== First <<z>>\n\n[#b]\n== Second <<#>>\n\n[#z]\n== Z";
    let mut doc = parser.parse_deferred(source);
    doc.resolve_references(&ClaimsTheDocument, &HtmlInlineRenderer::new());

    let claimed = outline_of(&doc);
    assert_eq!(claimed[0], r##"x <a href="/en/#">[]</a>"##);
    assert_eq!(claimed[2], r##"b: Second <a href="/en/#">[]</a>"##);

    // A later sweep that leaves it alone shows the section.
    let catalog = doc.catalog().clone();
    doc.resolve_references(&CatalogResolver::new(&catalog), &HtmlInlineRenderer::new());

    assert_eq!(
        outline_of(&doc),
        [
            r##"x <a href="#">First [z]</a>"##,
            r##"a: First <a href="#z">[z]</a>"##,
            r##"b: Second <a href="#">First [z]</a>"##,
            "z: Z"
        ]
    );
}

#[test]
fn a_derived_reference_shows_its_mark_only_where_it_is_set() {
    assert_eq!(
        format!("{:?}", DerivedReference::new("#".into(), "T".into())),
        r##"DerivedReference { href: "#", text: "T" }"##
    );

    assert!(
        format!("{:?}", Parser::default().parse_deferred("<<#>>"))
            .contains(r##"text: "[^top]", shows_first_section: true }"##)
    );

    assert!(
        format!("{:?}", Parser::default().parse_deferred("= T\n\n<<#>>"))
            .contains(r##"text: "T", shows_header_title: true }"##)
    );
}
