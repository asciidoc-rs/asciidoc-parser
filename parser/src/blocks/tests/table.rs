//! Tests for the basic PSV table block, covering the examples in
//! `ref/asciidoc-lang/docs/modules/tables/pages/build-a-basic-table.adoc`.

use crate::{
    HasSpan, Parser, Span,
    blocks::{
        Block, ColumnStyle, ContentModel, DataFormat, FindBlocks, HorizontalAlignment, IsBlock,
        TableBlock, TableCellContent, VerticalAlignment,
    },
    content::SubstitutionGroup,
    parser::ModificationContext,
};

/// Parse `source` as a single block and return the [`TableBlock`] it produced.
fn parse_table(source: &str) -> TableBlock<'_> {
    let mut parser = Parser::default();
    let mi = Block::parse(Span::new(source), &mut parser)
        .unwrap_if_no_warnings()
        .unwrap();

    match mi.item {
        Block::Table(table) => table,
        other => panic!("expected a table block, got {other:?}"),
    }
}

/// Collect the rendered content of every cell in a row.
///
/// Every cell in these basic-table tests uses the default (inline) style, so a
/// cell is expected to hold [`TableCellContent::Simple`].
fn row_text(row: &crate::blocks::TableRow<'_>) -> Vec<String> {
    row.cells()
        .iter()
        .map(|cell| match cell.content() {
            TableCellContent::Simple(content) => content.rendered().to_string(),
            TableCellContent::AsciiDoc(_) => panic!("expected simple cell content"),
        })
        .collect()
}

#[test]
fn two_columns_three_rows() {
    // From <<ex-rows>>: two columns via `cols`, three body rows, no header.
    let table = parse_table(
        "[cols=\"1,1\"]\n|===\n|Cell in column 1, row 1\n|Cell in column 2, row 1\n\n|Cell in column 1, row 2\n|Cell in column 2, row 2\n\n|Cell in column 1, row 3\n|Cell in column 2, row 3\n|===",
    );

    assert_eq!(table.content_model(), ContentModel::Table);
    assert_eq!(table.raw_context().as_ref(), "table");
    assert_eq!(table.columns().len(), 2);
    assert!(table.header_row().is_none());

    let rows: Vec<_> = table.body_rows().iter().map(row_text).collect();
    assert_eq!(
        rows,
        vec![
            vec![
                "Cell in column 1, row 1".to_string(),
                "Cell in column 2, row 1".to_string()
            ],
            vec![
                "Cell in column 1, row 2".to_string(),
                "Cell in column 2, row 2".to_string()
            ],
            vec![
                "Cell in column 1, row 3".to_string(),
                "Cell in column 2, row 3".to_string()
            ],
        ]
    );
}

#[test]
fn multiple_cells_on_one_line() {
    // From <<ex-rows>>: a row may place several cells on a single line, each
    // separated by a space followed by a vertical bar.
    let table = parse_table(
        "[cols=\"1,1\"]\n|===\n|Cell in column 1, row 1\n|Cell in column 2, row 1\n\n|Cell in column 1, row 2 |Cell in column 2, row 2\n|Cell in column 1, row 3 |Cell in column 2, row 3\n|===",
    );

    assert_eq!(table.body_rows().len(), 3);
    assert_eq!(
        row_text(&table.body_rows()[2]),
        vec![
            "Cell in column 1, row 3".to_string(),
            "Cell in column 2, row 3".to_string()
        ]
    );
}

#[test]
fn implicit_header_row() {
    // From <<ex-header>>: the first line after the delimiter is non-empty and
    // is followed by a blank line, so it becomes the header row.
    let table = parse_table(
        "[cols=\"1,1\"]\n|===\n|Cell in column 1, header row |Cell in column 2, header row\n\n|Cell in column 1, row 2\n|Cell in column 2, row 2\n\n|Cell in column 1, row 3\n|Cell in column 2, row 3\n|===",
    );

    let header = table.header_row().unwrap();
    assert_eq!(
        row_text(header),
        vec![
            "Cell in column 1, header row".to_string(),
            "Cell in column 2, header row".to_string()
        ]
    );

    assert_eq!(table.body_rows().len(), 2);
}

#[test]
fn implicit_columns_from_first_row() {
    // From add-columns.adoc <<ex-implicit>>: with no `cols` attribute and a
    // blank line before the first row, the column count comes from the
    // first row's cell count and there is no header.
    let table = parse_table(
        "|===\n\n|Cell in column 1, row 1 |Cell in column 2, row 1 |Cell in column 3, row 1\n\n|Cell in column 1, row 2\n|Cell in column 2, row 2\n|Cell in column 3, row 2\n|===",
    );

    assert_eq!(table.columns().len(), 3);
    assert!(table.header_row().is_none());
    assert_eq!(table.body_rows().len(), 2);
    assert_eq!(
        row_text(&table.body_rows()[0]),
        vec![
            "Cell in column 1, row 1".to_string(),
            "Cell in column 2, row 1".to_string(),
            "Cell in column 3, row 1".to_string()
        ]
    );
}

#[test]
fn column_multiplier() {
    // From add-columns.adoc: `cols="5,3*"` yields one column then three more.
    let table = parse_table("[cols=\"5,3*\"]\n|===\n|a |b |c |d\n|===");

    let widths: Vec<usize> = table.columns().iter().map(|c| c.width()).collect();
    assert_eq!(widths, vec![5, 1, 1, 1]);
}

#[test]
fn table_width_attribute() {
    // The `width` attribute reports an integer percentage; the trailing `%` is
    // optional.
    assert_eq!(parse_table("[width=75%]\n|===\n|a\n|===").width(), Some(75));
    assert_eq!(parse_table("[width=75]\n|===\n|a\n|===").width(), Some(75));

    // No `width` attribute means no fixed width.
    assert_eq!(parse_table("|===\n|a\n|===").width(), None);

    // Values outside the 1-to-100 range, or non-integer values, are ignored.
    assert_eq!(parse_table("[width=0]\n|===\n|a\n|===").width(), None);
    assert_eq!(parse_table("[width=101]\n|===\n|a\n|===").width(), None);
    assert_eq!(parse_table("[width=half]\n|===\n|a\n|===").width(), None);
}

#[test]
fn autowidth_option_makes_columns_autowidth() {
    // The shorthand `%autowidth` and the formal `options="autowidth"` both set
    // the table to autowidth, and every column inherits the setting.
    for source in [
        "[%autowidth]\n|===\n|a |b\n|===",
        "[options=\"autowidth\"]\n|===\n|a |b\n|===",
    ] {
        let table = parse_table(source);
        assert!(table.is_autowidth());
        assert!(table.columns().iter().all(|c| c.is_autowidth()));
    }

    // A column that inherits autowidth from the table's `autowidth` option
    // still becomes autowidth, but retains the explicit width from its
    // specifier (the width is simply not used to size an autowidth column).
    let table = parse_table("[%autowidth,cols=\"2,1\"]\n|===\n|a |b\n|===");
    assert!(table.columns().iter().all(|c| c.is_autowidth()));
    let widths: Vec<usize> = table.columns().iter().map(|c| c.width()).collect();
    assert_eq!(widths, vec![2, 1]);

    // Without the option, the table and its columns keep proportional widths.
    let table = parse_table("|===\n|a |b\n|===");
    assert!(!table.is_autowidth());
    assert!(table.columns().iter().all(|c| !c.is_autowidth()));
}

#[test]
fn autowidth_column_via_tilde() {
    // The `~` width value marks only that column as autowidth, leaving the
    // others at their explicit width; the table itself is not autowidth.
    let table = parse_table("[cols=\"25h,~,~\"]\n|===\n|a |b |c\n|===");

    let columns: Vec<(usize, bool)> = table
        .columns()
        .iter()
        .map(|c| (c.width(), c.is_autowidth()))
        .collect();
    assert_eq!(columns, vec![(25, false), (1, true), (1, true)]);
    assert!(!table.is_autowidth());
}

#[test]
fn cell_content_is_substituted() {
    // Cell content flows through the normal substitution pipeline.
    let table = parse_table("|===\n|*bold* and _italic_\n|===");

    assert_eq!(
        row_text(&table.body_rows()[0]),
        vec!["<strong>bold</strong> and <em>italic</em>".to_string()]
    );
}

#[test]
fn leading_and_trailing_whitespace_stripped() {
    // From <<ex-more-cells>>: leading and trailing spaces around cell content
    // are stripped.
    let table = parse_table("[cols=\"1,1\"]\n|===\n|a |    b spaced\n|===");

    assert_eq!(
        row_text(&table.body_rows()[0]),
        vec!["a".to_string(), "b spaced".to_string()]
    );
}

#[test]
fn block_is_recognized_via_debug() {
    let mut parser = Parser::default();
    let mi = Block::parse(Span::new("|===\n|a |b\n|==="), &mut parser)
        .unwrap_if_no_warnings()
        .unwrap();

    let debug_output = format!("{:?}", mi.item);
    assert!(debug_output.starts_with("Block::Table"));
}

#[test]
fn unterminated_table_warns() {
    let mut parser = Parser::default();
    let maw = Block::parse(Span::new("|===\n|a |b"), &mut parser);

    assert!(maw.warnings.iter().any(|w| matches!(
        w.kind,
        crate::warnings::WarningKind::UnterminatedDelimitedBlock
    )));
}

#[test]
fn block_level_accessors() {
    // Exercise every `IsBlock`/`HasSpan` accessor through the `Block` enum
    // (rather than the unwrapped `TableBlock`) so the delegating match arms in
    // `block.rs` are covered.
    let mut parser = Parser::default();
    let block = Block::parse(Span::new("|===\n|a |b\n|==="), &mut parser)
        .unwrap_if_no_warnings()
        .unwrap()
        .item;

    assert_eq!(block.content_model(), ContentModel::Table);
    assert_eq!(block.raw_context().as_ref(), "table");
    assert_eq!(block.resolved_context().as_ref(), "table");
    assert!(block.rendered_content().is_none());
    assert_eq!(block.child_blocks().count(), 0);
    assert!(block.declared_style().is_none());
    assert!(block.id().is_none());
    assert!(block.roles().is_empty());
    assert!(block.options().is_empty());
    assert!(block.title_source().is_none());
    assert!(block.title().is_none());
    assert!(block.anchor().is_none());
    assert!(block.anchor_reftext().is_none());
    assert!(block.attrlist().is_none());
    assert_eq!(block.substitution_group(), SubstitutionGroup::Normal);
    assert_eq!(block.span().data(), "|===\n|a |b\n|===");
}

#[test]
fn escaped_cell_separator() {
    // A backslash-escaped separator (`\|`) is not a cell boundary; the
    // backslash is stripped from the rendered cell content.
    let table = parse_table("|===\n|a \\| b\n|===");

    assert_eq!(table.body_rows().len(), 1);
    assert_eq!(row_text(&table.body_rows()[0]), vec!["a | b".to_string()]);
}

#[test]
fn separator_after_backslash_is_escaped() {
    // The escape check inspects only the single byte before the separator, so a
    // separator preceded by a backslash is escaped even when that backslash is
    // itself preceded by another one. `|a\\|b` is therefore one cell whose
    // content is `a\|b` (the escaping backslash is stripped), matching
    // Asciidoctor, whose check is likewise the single-character
    // `pre_match.end_with? '\'`.
    let table = parse_table("|===\n|a\\\\|b\n|===");

    assert_eq!(table.body_rows().len(), 1);
    assert_eq!(row_text(&table.body_rows()[0]), vec!["a\\|b".to_string()]);
}

#[test]
fn cols_with_empty_specifier() {
    // An empty entry in the `cols` list (e.g. from a doubled comma) contributes
    // a default column, matching Asciidoctor: `cols="1,,1"` yields three
    // columns.
    let table = parse_table("[cols=\"1,,1\"]\n|===\n|a |b |c\n|===");

    assert_eq!(table.columns().len(), 3);
}

#[test]
fn no_cols_and_no_cell_separator() {
    // A table whose text contains no cell separator at all is recovered as a
    // single cell (with a warning about the missing leading separator), so it
    // has one column and one row, matching Asciidoctor.
    let (table, warnings) = parse_table_with_warnings("|===\nnot a cell\n|===");

    assert_eq!(table.columns().len(), 1);
    assert!(table.header_row().is_none());
    assert_eq!(table.body_rows().len(), 1);
    assert_eq!(
        row_text(&table.body_rows()[0]),
        vec!["not a cell".to_string()]
    );

    assert_eq!(warnings.len(), 1);
    assert_eq!(
        warnings[0].kind,
        crate::warnings::WarningKind::TableMissingLeadingSeparator
    );
    assert_eq!(warnings[0].location.data(), "not a cell\n");
}

#[test]
fn header_option_without_cells() {
    // The `header` option forces header handling even when the table has no
    // complete row, exercising the empty-header-row branch. The text recovered
    // as a cell doesn't fill the two columns, so its row is dropped.
    let (table, warnings) =
        parse_table_with_warnings("[%header,cols=\"1,1\"]\n|===\nnot a cell\n|===");

    assert_eq!(table.columns().len(), 2);
    assert!(table.header_row().is_none());
    assert!(table.body_rows().is_empty());

    let kinds: Vec<_> = warnings.iter().map(|w| w.kind.clone()).collect();
    assert_eq!(
        kinds,
        vec![
            crate::warnings::WarningKind::TableMissingLeadingSeparator,
            crate::warnings::WarningKind::TableIncompleteRowAtEndOfTable,
        ]
    );
}

#[test]
fn table_with_only_blank_lines_has_no_cells() {
    // Blank text is not recovered as a cell.
    let table = parse_table("|===\n\n|===");

    assert!(table.columns().is_empty());
    assert!(table.body_rows().is_empty());
}

#[test]
fn titled_table_is_captioned() {
    // A block title on a table produces both a title and an automatic caption
    // ("Table 1. ") drawn from the default `table-caption` value.
    let table = parse_table(".A table with a title\n|===\n|a |b\n|===");

    assert_eq!(table.title(), Some("A table with a title"));
    assert_eq!(table.caption(), Some("Table 1. "));
    assert_eq!(table.number(), Some(1));
}

#[test]
fn untitled_table_has_no_caption() {
    // Without a title, a table is not captioned and does not consume a number.
    let table = parse_table("|===\n|a |b\n|===");

    assert!(table.title().is_none());
    assert!(table.caption().is_none());
    assert!(table.number().is_none());
}

#[test]
fn caption_and_number_are_reported_through_the_isblock_trait() {
    // A generic `T: IsBlock` consumer resolves to the trait methods rather than
    // the inherent ones, so a captioned table must be reported correctly
    // through the trait interface too (not silently `None`).
    fn via_trait<'src>(block: &impl IsBlock<'src>) -> (Option<String>, Option<usize>) {
        (block.caption().map(str::to_string), block.number())
    }

    let table = parse_table(".A table with a title\n|===\n|a |b\n|===");
    assert_eq!(via_trait(&table), (Some("Table 1. ".to_string()), Some(1)));

    let untitled = parse_table("|===\n|a |b\n|===");
    assert_eq!(via_trait(&untitled), (None, None));
}

#[test]
fn captioned_tables_are_numbered_in_document_order() {
    // Only titled tables consume a number, and they are numbered in document
    // order across the whole document.
    let doc = Parser::default()
        .parse(".First\n|===\n|a\n|===\n\n|===\n|b\n|===\n\n.Second\n|===\n|c\n|===");

    let captions: Vec<(Option<&str>, Option<usize>)> = doc
        .child_blocks()
        .filter_map(|block| match block {
            Block::Table(table) => Some((table.caption(), table.number())),
            _ => None,
        })
        .collect();

    assert_eq!(
        captions,
        vec![
            (Some("Table 1. "), Some(1)),
            (None, None),
            (Some("Table 2. "), Some(2)),
        ]
    );
}

#[test]
fn table_caption_can_be_relabeled() {
    // The label portion of the caption is taken from the `table-caption`
    // document attribute.
    let doc = Parser::default().parse(":table-caption: Spreadsheet\n\n.Numbers\n|===\n|a\n|===");

    let caption = doc.child_blocks().find_map(|block| match block {
        Block::Table(table) => table.caption().map(|c| c.to_string()),
        _ => None,
    });

    assert_eq!(caption.as_deref(), Some("Spreadsheet 1. "));
}

#[test]
fn unsetting_table_caption_suppresses_the_label() {
    // When `table-caption` is unset, a titled table keeps its title but
    // receives no caption (and no number).
    let doc = Parser::default().parse(":!table-caption:\n\n.Numbers\n|===\n|a\n|===");

    let table = doc
        .child_blocks()
        .find_map(|block| match block {
            Block::Table(table) => Some(table),
            _ => None,
        })
        .unwrap();

    assert_eq!(table.title(), Some("Numbers"));
    assert!(table.caption().is_none());
}

#[test]
fn empty_table_caption_suppresses_the_label() {
    // An explicitly empty `table-caption` value (a distinct AsciiDoc operation
    // from a hard unset, e.g. `:!table-caption:`) is also treated as "no
    // label": each titled table keeps its title but receives no caption and
    // does not consume a table number. This exercises the empty-label guard
    // separately from the `Unset` path.
    let mut parser = Parser::default().with_intrinsic_attribute(
        "table-caption",
        "",
        ModificationContext::Anywhere,
    );
    let doc = parser.parse(".First\n|===\n|a\n|===\n\n.Second\n|===\n|b\n|===");

    let observed: Vec<(Option<&str>, Option<&str>)> = doc
        .child_blocks()
        .filter_map(|block| match block {
            Block::Table(table) => Some((table.title(), table.caption())),
            _ => None,
        })
        .collect();

    assert_eq!(
        observed,
        vec![(Some("First"), None), (Some("Second"), None)]
    );
}

#[test]
fn caption_attribute_sets_the_label_verbatim() {
    // An explicit `caption` attribute provides the label exactly as written,
    // including its trailing space, with no automatically inserted number.
    let table =
        parse_table("[caption=\"Table A. \"]\n.A table with a custom label\n|===\n|a\n|===");

    assert_eq!(table.title(), Some("A table with a custom label"));
    assert_eq!(table.caption(), Some("Table A. "));
}

#[test]
fn caption_attribute_does_not_consume_a_table_number() {
    // A table labeled with an explicit `caption` is skipped by the
    // document-wide counter, so a following `table-caption` table is
    // numbered as if the explicitly captioned table were not there.
    let doc = Parser::default().parse(
        ".First\n|===\n|a\n|===\n\n[caption=\"Table A. \"]\n.Custom\n|===\n|b\n|===\n\n.Third\n|===\n|c\n|===",
    );

    let captions: Vec<(Option<&str>, Option<usize>)> = doc
        .child_blocks()
        .filter_map(|block| match block {
            Block::Table(table) => Some((table.caption(), table.number())),
            _ => None,
        })
        .collect();

    // The explicitly-captioned middle table carries its label but no number.
    assert_eq!(
        captions,
        vec![
            (Some("Table 1. "), Some(1)),
            (Some("Table A. "), None),
            (Some("Table 2. "), Some(2)),
        ]
    );
}

#[test]
fn caption_attribute_applies_even_when_table_caption_is_unset() {
    // The `caption` attribute is honored independently of `table-caption`, so
    // it still labels a titled table even when `table-caption` has been
    // unset.
    let doc = Parser::default()
        .parse(":!table-caption:\n\n[caption=\"Forced. \"]\n.Numbers\n|===\n|a\n|===");

    let caption = doc.child_blocks().find_map(|block| match block {
        Block::Table(table) => table.caption().map(|c| c.to_string()),
        _ => None,
    });

    assert_eq!(caption.as_deref(), Some("Forced. "));
}

#[test]
fn caption_attribute_is_ignored_without_a_title() {
    // The caption labels a title; with no title there is nothing to caption, so
    // an untitled table carries no caption even when `caption` is set.
    let table = parse_table("[caption=\"Table A. \"]\n|===\n|a\n|===");

    assert!(table.title().is_none());
    assert!(table.caption().is_none());
}

#[test]
fn empty_caption_attribute_suppresses_the_label() {
    // An explicitly empty `caption` (e.g. `[caption=]`) removes the label on
    // the table: the title is kept but no caption (and no number) is
    // assigned, so the title renders with no prefix.
    let table = parse_table("[caption=]\n.A table with a title but no label\n|===\n|a\n|===");

    assert_eq!(table.title(), Some("A table with a title but no label"));
    assert!(table.caption().is_none());
}

#[test]
fn empty_caption_attribute_does_not_consume_a_table_number() {
    // A table whose label is removed with an empty `caption` is skipped by the
    // document-wide counter, so a following `table-caption` table is numbered
    // as if the unlabeled table were not there.
    let doc = Parser::default().parse(
        ".First\n|===\n|a\n|===\n\n[caption=]\n.Unlabeled\n|===\n|b\n|===\n\n.Third\n|===\n|c\n|===",
    );

    let captions: Vec<(Option<&str>, Option<usize>)> = doc
        .child_blocks()
        .filter_map(|block| match block {
            Block::Table(table) => Some((table.caption(), table.number())),
            _ => None,
        })
        .collect();

    assert_eq!(
        captions,
        vec![
            (Some("Table 1. "), Some(1)),
            (None, None),
            (Some("Table 2. "), Some(2)),
        ]
    );
}

#[test]
fn malformed_vertical_operator_is_skipped() {
    // A dot in a column specifier introduces a vertical alignment operator,
    // which must be followed by `<`, `>`, or `^` (a dot may stand alone only
    // directly after a horizontal alignment operator). When the dot is followed
    // by anything else (here the letter `x`), the specifier is not a valid
    // column specifier, and Asciidoctor skips it: the table has the one
    // column that `1` describes.
    let table = parse_table("[cols=\".x,1\"]\n|===\n|a |b\n|===");

    let columns = table.columns();
    assert_eq!(columns.len(), 1);
    assert_eq!(columns[0].width(), 1);
    assert_eq!(table.body_rows().len(), 2);
}

#[test]
fn literal_column_processes_content_verbatim() {
    // The `l` (literal) style processes a cell's content with the verbatim
    // substitution group: inline markup like `*z*` is left intact and only the
    // special characters are escaped, in contrast to the default style's normal
    // substitutions.
    let table = parse_table("[cols=\"l\"]\n|===\n|lit *z* and <x>\n|===");

    assert_eq!(table.columns()[0].style(), ColumnStyle::Literal);

    match table.body_rows()[0].cells()[0].content() {
        TableCellContent::Simple(content) => {
            assert_eq!(content.rendered(), "lit *z* and &lt;x&gt;");
        }
        TableCellContent::AsciiDoc(_) => panic!("expected simple cell content"),
    }
}

#[test]
fn malformed_style_operator_is_skipped() {
    // The style operator is a single letter in the last position, so a
    // specifier with trailing junk (here `em`, perhaps a typo for the `e`
    // style) is not a valid column specifier. Asciidoctor skips it rather than
    // honoring the first letter, so the table has the one column that `2`
    // describes, with the default style.
    let table = parse_table("[cols=\"1em,2\"]\n|===\n|a\n|===");

    assert_eq!(table.columns().len(), 1);
    assert_eq!(table.columns()[0].width(), 2);
    assert_eq!(table.columns()[0].style(), ColumnStyle::Default);
}

#[test]
fn header_cell_inherits_column_alignment() {
    // A header cell with no alignment operator of its own falls back to its
    // column's alignment, exactly like a body cell. Only the column *style* is
    // suppressed for a header row, not the column alignment. Here column 1 is
    // centered horizontally and bottom-aligned vertically (`^.>`); column 2 has
    // no operators and keeps the defaults.
    let table = parse_table(
        "[cols=\"^.>2,1\",options=\"header\"]\n|===\n|Header A |Header B\n\n|body a |body b\n|===",
    );

    let header = table.header_row().unwrap();
    let header_cells = header.cells();

    assert_eq!(header_cells[0].h_align(), HorizontalAlignment::Center);
    assert_eq!(header_cells[0].v_align(), VerticalAlignment::Bottom);
    assert_eq!(header_cells[1].h_align(), HorizontalAlignment::Left);
    assert_eq!(header_cells[1].v_align(), VerticalAlignment::Top);

    // The body cells resolve to the same column alignment, confirming the
    // header now matches the body.
    let body_cells = table.body_rows()[0].cells();

    assert_eq!(body_cells[0].h_align(), HorizontalAlignment::Center);
    assert_eq!(body_cells[0].v_align(), VerticalAlignment::Bottom);
    assert_eq!(body_cells[1].h_align(), HorizontalAlignment::Left);
    assert_eq!(body_cells[1].v_align(), VerticalAlignment::Top);
}

#[test]
fn header_cell_operator_overrides_column_alignment() {
    // A header cell's own alignment operator still takes precedence over the
    // column's alignment, just as for a body cell. The column is left/top by
    // default; the first header cell's `>` operator right-aligns it.
    let table = parse_table(
        "[cols=\"2,1\",options=\"header\"]\n|===\n>|Header A |Header B\n\n|body a |body b\n|===",
    );

    let header_cells = table.header_row().unwrap().cells();

    assert_eq!(header_cells[0].h_align(), HorizontalAlignment::Right);
    assert_eq!(header_cells[1].h_align(), HorizontalAlignment::Left);
}

#[test]
fn csv_header_cell_inherits_column_alignment() {
    // A data-format (CSV) header cell carries no per-cell specifier, so its
    // alignment comes entirely from the column — including in the header row.
    let table = parse_table(
        "[format=\"csv\",cols=\"^.>2,1\",options=\"header\"]\n|===\nHeader A,Header B\nbody a,body b\n|===",
    );

    let header_cells = table.header_row().unwrap().cells();

    assert_eq!(header_cells[0].h_align(), HorizontalAlignment::Center);
    assert_eq!(header_cells[0].v_align(), VerticalAlignment::Bottom);
    assert_eq!(header_cells[1].h_align(), HorizontalAlignment::Left);
    assert_eq!(header_cells[1].v_align(), VerticalAlignment::Top);
}

#[test]
fn asciidoc_cell_resolves_references_in_nested_blocks() {
    // Cross-references inside an AsciiDoc cell are resolved during the
    // document's reference-resolution pass, which descends into the cell's
    // nested blocks.
    let doc = Parser::default()
        .parse("[#target]\nTarget paragraph.\n\n[cols=\"a\"]\n|===\n|See xref:target[].\n|===");

    let table = doc
        .child_blocks()
        .find_map(|block| match block {
            Block::Table(table) => Some(table),
            _ => None,
        })
        .unwrap();

    let blocks = match table.body_rows()[0].cells()[0].content() {
        TableCellContent::AsciiDoc(cell) => cell.blocks(),
        TableCellContent::Simple(_) => panic!("expected AsciiDoc cell content"),
    };

    let rendered = blocks[0].rendered_content().unwrap();
    assert!(
        rendered.contains("href=\"#target\""),
        "xref was not resolved: {rendered}"
    );
}

#[test]
fn asciidoc_cell_attributes_are_scoped_to_the_cell() {
    // An AsciiDoc cell inherits the parent document's attributes, but an
    // attribute it defines is scoped to the cell and does not leak back into
    // the parent document (matching Asciidoctor).
    let mut parser = Parser::default();
    let doc = parser.parse(
        ":parent-attr: inherited\n\n[cols=\"a\"]\n|===\n|\n:cell-attr: leaked\ncell sees: {parent-attr} {cell-attr}\n|===",
    );

    let table = doc
        .child_blocks()
        .find_map(|block| match block {
            Block::Table(table) => Some(table),
            _ => None,
        })
        .unwrap();

    let blocks = match table.body_rows()[0].cells()[0].content() {
        TableCellContent::AsciiDoc(cell) => cell.blocks(),
        TableCellContent::Simple(_) => panic!("expected AsciiDoc cell content"),
    };

    // Inside the cell, both the inherited parent attribute and the cell's own
    // attribute resolve.
    let rendered: String = blocks
        .iter()
        .filter_map(|block| block.rendered_content())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        rendered.contains("inherited"),
        "cell did not inherit the parent attribute: {rendered}"
    );
    assert!(
        rendered.contains("leaked"),
        "cell did not see its own attribute: {rendered}"
    );

    // The attribute defined inside the cell did not leak into the parent, while
    // the parent's own attribute is unaffected.
    assert!(!parser.has_attribute("cell-attr"));
    assert!(parser.has_attribute("parent-attr"));
}

#[test]
fn asciidoc_cell_is_always_nested() {
    // An AsciiDoc cell is a nested, standalone document, so `is_nested()` is
    // always true (mirroring Asciidoctor's `Document#nested?`).
    let doc = Parser::default().parse("[cols=\"a\"]\n|===\n|nested content\n|===");

    let table = doc
        .child_blocks()
        .find_map(|block| match block {
            Block::Table(table) => Some(table),
            _ => None,
        })
        .unwrap();

    match table.body_rows()[0].cells()[0].content() {
        TableCellContent::AsciiDoc(cell) => assert!(cell.is_nested()),
        TableCellContent::Simple(_) => panic!("expected AsciiDoc cell content"),
    }
}

#[test]
fn asciidoc_cell_exposes_inherited_attributes_for_introspection() {
    // The cell's attribute state is scoped to the cell and restored on the
    // parser once the cell is parsed, so it can no longer be read from the
    // parser. The cell nonetheless retains a snapshot of it, letting a
    // caller introspect the nested document's attributes — both those
    // inherited from the parent and any the cell set for itself — after
    // parsing has finished.
    let doc = Parser::default().parse(
        ":parent-attr: inherited\n\n[cols=\"a\"]\n|===\n|\n:cell-attr: local\ncontent\n|===",
    );

    let table = doc
        .child_blocks()
        .find_map(|block| match block {
            Block::Table(table) => Some(table),
            _ => None,
        })
        .unwrap();

    let TableCellContent::AsciiDoc(cell) = table.body_rows()[0].cells()[0].content() else {
        panic!("expected AsciiDoc cell content");
    };

    // The inherited parent attribute is visible on the nested document and
    // equal to what the parent document sees.
    assert!(cell.is_attribute_set("parent-attr"));
    assert_eq!(
        cell.attribute_value("parent-attr"),
        doc.attribute_value("parent-attr")
    );

    // The attribute the cell set for itself is visible on the cell but did not
    // leak into the parent document.
    assert!(cell.is_attribute_set("cell-attr"));
    assert!(cell.has_attribute("cell-attr"));
    assert!(!doc.has_attribute("cell-attr"));

    // An attribute that neither the parent nor the cell defines is absent.
    assert!(!cell.has_attribute("no-such-attr"));
    assert!(!cell.is_attribute_set("no-such-attr"));
}

#[test]
fn include_expanded_asciidoc_cell_exposes_inherited_attributes_for_introspection() {
    // A cell whose first line is an `include::` directive is parsed from an
    // owned, include-expanded source (the `CellStore::Owned` variant) rather
    // than borrowed from the document source. The introspection accessors reach
    // through that owned store just the same, so the nested document still
    // reports itself nested and exposes the attributes it inherited.
    use crate::{SafeMode, tests::fixtures::inline_file_handler::InlineFileHandler};

    let handler = InlineFileHandler::from_pairs([("fixtures/cell.adoc", "included cell content")]);
    let doc = Parser::default()
        .with_safe_mode(SafeMode::Server)
        .with_include_file_handler(handler)
        .with_intrinsic_attribute("outdir", "/path/to/output", ModificationContext::ApiOnly)
        .parse("|===\na|include::fixtures/cell.adoc[]\n|===");

    let table = doc
        .child_blocks()
        .find_map(|block| match block {
            Block::Table(table) => Some(table),
            _ => None,
        })
        .unwrap();

    let TableCellContent::AsciiDoc(cell) = table.body_rows()[0].cells()[0].content() else {
        panic!("expected AsciiDoc cell content");
    };

    // The cell is the include-expanded (owned) variant, so this exercises the
    // owned-store branch of the introspection accessors.
    assert!(cell.is_nested());
    assert!(cell.is_attribute_set("outdir"));
    assert_eq!(
        cell.attribute_value("outdir"),
        doc.attribute_value("outdir")
    );
    assert!(!cell.has_attribute("no-such-attr"));
}

#[test]
fn asciidoc_cell_exposes_its_own_footnotes() {
    // An AsciiDoc cell keeps its own footnote registry, isolated from the
    // enclosing document. Its footnotes are retained and exposed via
    // `footnotes()`, so a renderer can emit the cell-local `#footnotes` block.
    let doc =
        Parser::default().parse("|===\na|AsciiDoc footnote:[A lightweight markup language.]\n|===");

    let table = doc
        .child_blocks()
        .find_map(|block| match block {
            Block::Table(table) => Some(table),
            _ => None,
        })
        .unwrap();

    let TableCellContent::AsciiDoc(cell) = table.body_rows()[0].cells()[0].content() else {
        panic!("expected AsciiDoc cell content");
    };

    // The footnote defined inside the cell is retained on the cell.
    let footnotes = cell.footnotes();
    assert_eq!(footnotes.len(), 1);
    assert_eq!(footnotes[0].index, "1");
    assert_eq!(footnotes[0].id, None);
    assert_eq!(footnotes[0].text, "A lightweight markup language.");

    // It is *not* shared with the enclosing document: the main document's
    // footnote registry stays empty.
    assert!(doc.catalog().footnotes().is_empty());
}

#[test]
fn include_expanded_asciidoc_cell_exposes_its_own_footnotes() {
    // A cell whose first line is an `include::` directive is parsed from an
    // owned, include-expanded source (the `CellStore::Owned` variant). Its
    // footnotes reach through the owned store the same way, exercising the
    // owned-store branch of `footnotes()`.
    use crate::{SafeMode, tests::fixtures::inline_file_handler::InlineFileHandler};

    let handler = InlineFileHandler::from_pairs([(
        "fixtures/cell.adoc",
        "AsciiDoc footnote:[A lightweight markup language.]",
    )]);

    let doc = Parser::default()
        .with_safe_mode(SafeMode::Server)
        .with_include_file_handler(handler)
        .parse("|===\na|include::fixtures/cell.adoc[]\n|===");

    let table = doc
        .child_blocks()
        .find_map(|block| match block {
            Block::Table(table) => Some(table),
            _ => None,
        })
        .unwrap();

    let TableCellContent::AsciiDoc(cell) = table.body_rows()[0].cells()[0].content() else {
        panic!("expected AsciiDoc cell content");
    };

    let footnotes = cell.footnotes();
    assert_eq!(footnotes.len(), 1);
    assert_eq!(footnotes[0].text, "A lightweight markup language.");

    assert!(doc.catalog().footnotes().is_empty());
}

#[test]
fn asciidoc_cell_footnote_resolves_cross_reference() {
    // A cross-reference inside a cell footnote is resolved during the
    // document's reference-resolution pass, against the shared catalog. The
    // resolved link is reflected in the exposed footnote text.
    let doc = Parser::default()
        .parse("[[target]]Anchored text.\n\n|===\na|Cell footnote:[See <<target>>.]\n|===");

    let table = doc
        .child_blocks()
        .find_map(|block| match block {
            Block::Table(table) => Some(table),
            _ => None,
        })
        .unwrap();

    let TableCellContent::AsciiDoc(cell) = table.body_rows()[0].cells()[0].content() else {
        panic!("expected AsciiDoc cell content");
    };

    let footnotes = cell.footnotes();
    assert_eq!(footnotes.len(), 1);
    assert_eq!(
        footnotes[0].text,
        r##"See <a href="#target">[target]</a>."##
    );
}

/// Collect the rendered text of every block in an AsciiDoc cell.
fn asciidoc_cell_text(table: &TableBlock<'_>, row: usize, col: usize) -> String {
    match table.body_rows()[row].cells()[col].content() {
        TableCellContent::AsciiDoc(cell) => cell
            .blocks()
            .iter()
            .filter_map(|block| block.rendered_content())
            .collect::<Vec<_>>()
            .join("\n"),
        TableCellContent::Simple(_) => panic!("expected AsciiDoc cell content"),
    }
}

#[test]
fn asciidoc_cell_cannot_modify_a_parent_attribute() {
    // An attribute set in the parent document is locked inside an AsciiDoc
    // cell: a reassignment is silently ignored, so the inherited value is
    // what the cell sees. The lock is scoped to the cell, so the parent
    // value is unchanged afterward.
    let mut parser = Parser::default();
    let doc = parser.parse(
        ":locked: parent\n\n[cols=\"a\"]\n|===\n|\n:locked: child\n\nvalue is {locked}\n|===",
    );
    let table = doc
        .child_blocks()
        .find_map(|block| match block {
            Block::Table(table) => Some(table),
            _ => None,
        })
        .unwrap();

    assert_eq!(asciidoc_cell_text(table, 0, 0), "value is parent");
    assert_eq!(
        parser.attribute_value("locked"),
        crate::document::InterpretedValue::Value("parent".to_string())
    );
}

#[test]
fn asciidoc_cell_may_set_an_attribute_unset_in_the_parent() {
    // Only attributes that are *set* in the parent are locked. An attribute
    // that is explicitly unset in the parent is not locked, so the cell may
    // assign it and the cell sees its own value (matching Asciidoctor,
    // which here diverges from the spec's "set or explicitly unset"
    // wording).
    let mut parser = Parser::default();
    let doc = parser.parse(
        ":locked: value\n:locked!:\n\n[cols=\"a\"]\n|===\n|\n:locked: child\n\nvalue is {locked}\n|===",
    );
    let table = doc
        .child_blocks()
        .find_map(|block| match block {
            Block::Table(table) => Some(table),
            _ => None,
        })
        .unwrap();

    assert_eq!(asciidoc_cell_text(table, 0, 0), "value is child");
}

#[test]
fn asciidoc_cell_may_set_sectnumlevels() {
    // The parent did not set `sectnumlevels`, so nothing locks it inside the
    // cell. An AsciiDoc cell is a nested, standalone document whose leading
    // attribute lines are its own header, and `sectnumlevels` is
    // header-settable, so a cell-body assignment is honored: the cell's
    // resolved `sectnumlevels` reflects the value the cell set (`1`), not
    // the inherited default (`3`), matching Asciidoctor.
    let doc = Parser::default()
        .parse("|===\na|\n:toc:\n:sectnums:\n:sectnumlevels: 1\n\n== Alpha\n\n=== Beta\n\nx\n|===");

    let table = doc
        .child_blocks()
        .find_map(|block| match block {
            Block::Table(table) => Some(table),
            _ => None,
        })
        .unwrap();

    let TableCellContent::AsciiDoc(cell) = table.body_rows()[0].cells()[0].content() else {
        panic!("expected AsciiDoc cell content");
    };

    assert_eq!(
        cell.attribute_value("sectnumlevels"),
        crate::document::InterpretedValue::Value("1".to_string())
    );

    // The other attributes the cell set are likewise honored (a bare
    // `:sectnums:` is set without a value).
    assert_eq!(
        cell.attribute_value("sectnums"),
        crate::document::InterpretedValue::Set
    );

    // Section numbering within the cell honors the cell-local depth, not just
    // the resolved attribute: `Alpha` (level 1) is numbered, while `Beta`
    // (level 2) falls beyond the cell's `sectnumlevels` of 1 and is left
    // unnumbered.
    let alpha = cell
        .blocks()
        .iter()
        .find_map(|b| match b {
            Block::Section(section) => Some(section),
            _ => None,
        })
        .unwrap();
    assert!(alpha.section_number().is_some());

    let beta = alpha
        .child_blocks()
        .find_map(|b| match b {
            Block::Section(section) => Some(section),
            _ => None,
        })
        .unwrap();
    assert!(beta.section_number().is_none());

    // The parent document is unaffected: its `sectnumlevels` stays unset
    // (so its sections are numbered to the default depth of 3).
    assert_eq!(
        doc.attribute_value("sectnumlevels"),
        crate::document::InterpretedValue::Unset
    );
}

#[test]
fn asciidoc_cell_reads_sectnumlevels_as_ruby_to_i() {
    // A cell reads `sectnumlevels` as Asciidoctor's `to_i` does, whether it
    // inherits a negative value from the parent's header or sets one itself.
    // A value the cell sets stays in the cell: the parent's sections after
    // the table keep the default depth. Expected values are Asciidoctor
    // 2.0.26's (`asciidoctor -e`).
    let unnumbered = |pairs: &[&str]| {
        pairs
            .iter()
            .map(|title| (title.to_string(), None))
            .collect::<Vec<_>>()
    };

    assert_eq!(
        section_numbers(
            "= Article\n:sectnums:\n:sectnumlevels: -1\n\n\
             |===\na|\n== Cell One\n\n=== Cell Inner\n|===\n"
        ),
        unnumbered(&["Cell One", "Cell Inner"])
    );

    // (No document title here, so the table is not in a preamble, which
    // `section_numbers` does not descend into.)
    let mut expected = unnumbered(&["Cell One", "Cell Inner"]);
    expected.extend(numbered(&[("Outer", "1"), ("Outer Inner", "1.1")]));
    assert_eq!(
        section_numbers(
            ":sectnums:\n\n\
             |===\na|\n:sectnums:\n:sectnumlevels: -1\n\n== Cell One\n\n=== Cell Inner\n|===\n\n\
             == Outer\n\n=== Outer Inner\n"
        ),
        expected
    );
}

/// Collect `(title, section number)` for every section in `blocks`, in
/// document order, descending into sections and into AsciiDoc table cells.
fn collect_section_numbers<'a>(
    blocks: impl Iterator<Item = &'a Block<'a>>,
    out: &mut Vec<(String, Option<String>)>,
) {
    for block in blocks {
        match block {
            Block::Section(section) => {
                out.push((
                    section.section_title().to_string(),
                    section.section_number().map(|n| n.to_string()),
                ));

                collect_section_numbers(section.child_blocks(), out);
            }

            Block::Table(table) => {
                for row in table.body_rows() {
                    for cell in row.cells() {
                        if let TableCellContent::AsciiDoc(cell) = cell.content() {
                            collect_section_numbers(cell.blocks().iter(), out);
                        }
                    }
                }
            }

            _ => {}
        }
    }
}

/// Parse `source` and return `(title, section number)` for every section in
/// it, including those inside AsciiDoc table cells.
fn section_numbers(source: &str) -> Vec<(String, Option<String>)> {
    let doc = Parser::default().parse(source);
    let mut out = vec![];
    collect_section_numbers(doc.child_blocks(), &mut out);
    out
}

/// Build the expected `section_numbers` result for sections that are all
/// numbered.
fn numbered(pairs: &[(&str, &str)]) -> Vec<(String, Option<String>)> {
    pairs
        .iter()
        .map(|(title, number)| (title.to_string(), Some(number.to_string())))
        .collect()
}

#[test]
fn asciidoc_cell_numbers_sections_independently_of_the_parent() {
    // Regression test for #1492: an AsciiDoc cell is a nested document with
    // its own section numbering. Its first section is numbered 1 regardless of
    // the sections that precede the table, and it does not advance the
    // enclosing document's counter, matching Asciidoctor.
    assert_eq!(
        section_numbers(
            "= Title\n:sectnums:\n\n== Zero\n\n|===\na|\n== Alpha\n\nx\n|===\n\n== First\n"
        ),
        numbered(&[("Zero", "1"), ("Alpha", "1"), ("First", "2")])
    );
}

#[test]
fn asciidoc_cell_in_an_appendix_numbers_normal_sections() {
    // Regression test for #1492: a cell inside an appendix numbers its own
    // sections as normal sections, and leaving the cell restores the
    // appendix numbering, so the appendix's next subsection continues at
    // `A.2` rather than `1.2`. Matches Asciidoctor.
    assert_eq!(
        section_numbers(
            "= T\n:sectnums:\n\n[appendix]\n== App\n\n=== Sub1\n\n|===\na|\n== Alpha\n\n=== Beta\n\nx\n|===\n\n=== Sub2\n"
        ),
        numbered(&[
            ("App", "A"),
            ("Sub1", "A.1"),
            ("Alpha", "1"),
            ("Beta", "1.1"),
            ("Sub2", "A.2"),
        ])
    );
}

#[test]
fn asciidoc_cell_does_not_advance_the_parent_subsection_counter() {
    // Regression test for #1492: a subsection-level heading in a cell must not
    // consume a number from the enclosing section's subsections (here in a
    // normal section and in an appendix). The cell is a nested document, so
    // its out-of-sequence `=== Deep` is a top-level section numbered `1`
    // (#1494), as in Asciidoctor.
    assert_eq!(
        section_numbers(
            "= T\n:sectnums:\n\n== One\n\n=== OneOne\n\n|===\na|\n=== Deep\n\n=== Deep2\n\nx\n|===\n\n=== OneTwo\n\n[appendix]\n== App\n\n|===\na|\n=== Deep\n\nx\n|===\n\n=== AppOne\n",
        ),
        numbered(&[
            ("One", "1"),
            ("OneOne", "1.1"),
            ("Deep", "1"),
            ("Deep2", "2"),
            ("OneTwo", "1.2"),
            ("App", "A"),
            ("Deep", "1"),
            ("AppOne", "A.1"),
        ])
    );
}

#[test]
fn asciidoc_cell_may_modify_an_exempt_attribute() {
    // A handful of attributes are exempt from the cell lock; `compat-mode` is
    // one of them, so a cell may modify it even though the parent set it,
    // while a non-exempt attribute (`locked`) stays at the inherited value.
    let mut parser = Parser::default();
    let doc = parser.parse(
        ":compat-mode: parent\n:locked: parent\n\n[cols=\"a\"]\n|===\n|\n:compat-mode: child\n:locked: child\n\nc={compat-mode} l={locked}\n|===",
    );
    let table = doc
        .child_blocks()
        .find_map(|block| match block {
            Block::Table(table) => Some(table),
            _ => None,
        })
        .unwrap();

    assert_eq!(asciidoc_cell_text(table, 0, 0), "c=child l=parent");
}

#[test]
fn cell_specifier_style_operator_locates_separator() {
    // A single lowercase letter directly in front of a `|` is a (style) cell
    // specifier, so the `|` is a cell separator: `a s|b` is two cells, not one.
    // A recognized style operator (here `s`) is applied to the cell.
    let table = parse_table("|===\n|a s|b\n|===");

    assert_eq!(table.columns().len(), 2);
    let rows: Vec<_> = table.body_rows().iter().map(row_text).collect();
    assert_eq!(rows, vec![vec!["a".to_string(), "b".to_string()]]);

    let cells = table.body_rows()[0].cells();
    assert_eq!(cells[0].style(), ColumnStyle::Default);
    assert_eq!(cells[1].style(), ColumnStyle::Strong);
}

#[test]
fn unrecognized_cell_style_operator_inherits_column_style() {
    // A single lowercase letter that isn't a recognized style operator (here
    // `z`) still locates the cell separator, but it leaves the cell's style
    // unset, so the cell inherits its column's style rather than reverting
    // to the default. This matches Asciidoctor, which ignores an
    // unrecognized cell style operator.
    let table = parse_table("[cols=\"m,m\"]\n|===\n|head1 |head2\n\nz|zee s|ess\n|===");

    let cells = table.body_rows()[0].cells();
    assert_eq!(cells[0].style(), ColumnStyle::Monospace);
    assert_eq!(cells[1].style(), ColumnStyle::Strong);
}

#[test]
fn span_operator_without_factor_is_cell_text() {
    // A span operator (`+`) needs a count in front of it. Without one it
    // belongs to the cell's text, and a ` +` that ends the text is a hard line
    // break.
    let table = parse_table("|===\n|a +|b\n| +|c\n|d .+|e\n|===");

    assert_eq!(table.columns().len(), 2);
    let rows: Vec<_> = table.body_rows().iter().map(row_text).collect();
    assert_eq!(rows, [["a<br>", "b"], ["+", "c"], ["d .+", "e"]]);
}

#[test]
fn operators_after_bare_span_or_duplication_operator_are_cell_text() {
    // The bare operator makes the whole token text, so the alignment and style
    // operators after it do not apply to the next cell.
    let table = parse_table("|===\n|a +e|b\n|c *.>s|d\n|===");

    let rows: Vec<_> = table.body_rows().iter().map(row_text).collect();
    assert_eq!(rows, [["a +e", "b"], ["c *.&gt;s", "d"]]);

    for row in table.body_rows() {
        assert_eq!(row.cells()[1].style(), ColumnStyle::Default);
        assert_eq!(row.cells()[1].v_align(), VerticalAlignment::Top);
    }
}

#[test]
fn bare_operator_does_not_start_a_cell_line() {
    // A line that opens with a bare operator continues the cell above it, so
    // the first row does not end with the first line.
    let table = parse_table("|===\n|a |b\n*|c |d\n|===");

    let rows: Vec<_> = table.body_rows().iter().map(row_text).collect();
    assert_eq!(rows, [["a", "b\n*", "c", "d"]]);
}

#[test]
fn factor_with_only_a_column_or_row_count_locates_separator() {
    let table = parse_table("|===\n|a 1.+|b\n|c .1+|d\n|e .2*|f\n|===");

    let rows: Vec<_> = table.body_rows().iter().map(row_text).collect();
    assert_eq!(rows, [["a", "b"], ["c", "d"], ["e", "f"]]);
}

#[test]
fn non_specifier_token_is_a_plain_cell_separator() {
    // A token in front of a `|` that does not parse as a cell specifier (here
    // the word `foo`, which is more than a single style letter) is ordinary
    // content: the `|` is still a plain cell separator, so `a foo|b` is two
    // cells (matching Asciidoctor).
    let table = parse_table("|===\n|a foo|b\n|===");

    let rows: Vec<_> = table.body_rows().iter().map(row_text).collect();
    assert_eq!(rows, vec![vec!["a foo".to_string(), "b".to_string()]]);
}

#[test]
fn dot_not_followed_by_vertical_operator_is_a_plain_cell_separator() {
    // A vertical alignment operator is a dot followed by `<`, `>`, or `^`. A
    // dot followed by anything else (here `.x`) is not a valid cell
    // specifier, so the `.x` is content and the `|` is a plain cell
    // separator: `a .x|b` is two cells (matching Asciidoctor).
    let table = parse_table("|===\n|a .x|b\n|===");

    let rows: Vec<_> = table.body_rows().iter().map(row_text).collect();
    assert_eq!(rows, vec![vec!["a .x".to_string(), "b".to_string()]]);
}

#[test]
fn cell_span_exceeding_columns_drops_overrunning_row() {
    // A span wider than the table overruns the grid. Matching Asciidoctor, the
    // whole overrunning row is dropped and a warning is emitted: here the
    // leading `x` cell is discarded along with the `3+|y` cell that
    // overshoots the two columns, and the following row (`z`, `w`) stays
    // aligned to the grid.
    let mut parser = Parser::default();
    let maw = Block::parse(
        Span::new("[cols=\"2*\"]\n|===\n|x 3+|y\n|z |w\n|==="),
        &mut parser,
    );

    assert!(maw.warnings.iter().any(|w| matches!(
        w.kind,
        crate::warnings::WarningKind::TableCellExceedsColumnCount
    )));

    let table = match maw.item.unwrap().item {
        Block::Table(table) => table,
        other => panic!("expected a table block, got {other:?}"),
    };
    let rows: Vec<_> = table.body_rows().iter().map(row_text).collect();
    assert_eq!(rows, vec![vec!["z".to_string(), "w".to_string()]]);
}

#[test]
fn row_fully_covered_by_rowspans_drops_following_cell() {
    // Two row-spanning cells (`.2+`) together cover every column of the next
    // row, so that row has no cells of its own to close it. The following
    // cell (`c1`) therefore overruns the pre-filled row and is dropped with
    // it (a column-count overrun warning), leaving `c2` and `d1` aligned as
    // the second body row. The trailing `d2` cell can't fill a row of its
    // own, so the table ends on an incomplete row that is dropped with an
    // end-of-table warning (matching Asciidoctor, which renders only two
    // rows here).
    let mut parser = Parser::default();
    let maw = Block::parse(
        Span::new("[cols=\"2*\"]\n|===\n.2+|a .2+|b\n|c1 |c2\n|d1 |d2\n|==="),
        &mut parser,
    );

    assert_eq!(
        maw.warnings
            .iter()
            .filter(|w| matches!(
                w.kind,
                crate::warnings::WarningKind::TableCellExceedsColumnCount
            ))
            .count(),
        1
    );
    assert_eq!(
        maw.warnings
            .iter()
            .filter(|w| matches!(
                w.kind,
                crate::warnings::WarningKind::TableIncompleteRowAtEndOfTable
            ))
            .count(),
        1
    );

    let table = match maw.item.unwrap().item {
        Block::Table(table) => table,
        other => panic!("expected a table block, got {other:?}"),
    };
    let rows: Vec<_> = table.body_rows().iter().map(row_text).collect();
    assert_eq!(
        rows,
        vec![
            vec!["a".to_string(), "b".to_string()],
            vec!["c2".to_string(), "d1".to_string()],
        ]
    );
}

#[test]
fn dropped_overrunning_cell_keeps_its_rowspan_carryover() {
    // When a cell that carries a row span is itself part of an overrunning row,
    // its already-reserved slots in the next rows are *not* rolled back when
    // the row is dropped. Matching Asciidoctor, the `2.2+|b` cell (colspan
    // 2, rowspan
    // 2) overruns the two-column row and is dropped with `a`, but its rowspan
    // still pre-fills the next row, so `c` overruns that pre-filled row and is
    // dropped too. Only `d` and `e` survive.
    let mut parser = Parser::default();
    let maw = Block::parse(
        Span::new("[cols=\"2*\"]\n|===\n|a 2.2+|b\n|c\n|d\n|e\n|==="),
        &mut parser,
    );

    assert_eq!(
        maw.warnings
            .iter()
            .filter(|w| matches!(
                w.kind,
                crate::warnings::WarningKind::TableCellExceedsColumnCount
            ))
            .count(),
        2
    );

    let table = match maw.item.unwrap().item {
        Block::Table(table) => table,
        other => panic!("expected a table block, got {other:?}"),
    };
    let rows: Vec<_> = table.body_rows().iter().map(row_text).collect();
    assert_eq!(rows, vec![vec!["d".to_string(), "e".to_string()]]);
}

#[test]
fn huge_row_span_factor_does_not_overallocate() {
    // A row span factor far larger than the table can never carry into rows
    // that don't exist, so it is clamped for the grid bookkeeping; without
    // the clamp, `.1000000000+` would resize the `active_rowspans` vector
    // to a billion entries (a multi-gigabyte allocation). The cell still
    // reports its literal parsed `rowspan` (matching Asciidoctor), and the
    // following cell, covered by the span, overruns and is dropped.
    let mut parser = Parser::default();
    let maw = Block::parse(Span::new("|===\n.1000000000+|a\n|b\n|==="), &mut parser);

    assert!(maw.warnings.iter().any(|w| matches!(
        w.kind,
        crate::warnings::WarningKind::TableCellExceedsColumnCount
    )));

    let table = match maw.item.unwrap().item {
        Block::Table(table) => table,
        other => panic!("expected a table block, got {other:?}"),
    };
    assert_eq!(table.body_rows().len(), 1);
    let cell = &table.body_rows()[0].cells()[0];
    assert_eq!(cell.colspan(), 1);
    assert_eq!(cell.rowspan(), 1_000_000_000);
    assert_eq!(row_text(&table.body_rows()[0]), vec!["a".to_string()]);
}

#[test]
fn duplication_clones_content_and_properties() {
    // A duplication factor (`<n>*`) clones the cell into `<n>` independent
    // cells, each an ordinary single-slot cell (colspan and rowspan of 1)
    // that carries the original's content and style. Here `3*e|x` becomes
    // three emphasized cells, each holding `x`.
    let table = parse_table("[cols=\"3*\"]\n|===\n3*e|x\n|===");
    let cells = table.body_rows()[0].cells();
    assert_eq!(cells.len(), 3);
    for cell in cells {
        assert_eq!(cell.colspan(), 1);
        assert_eq!(cell.rowspan(), 1);
        assert_eq!(cell.style(), ColumnStyle::Emphasis);
    }
    assert_eq!(
        row_text(&table.body_rows()[0]),
        vec!["x".to_string(), "x".to_string(), "x".to_string()]
    );
}

#[test]
fn duplication_factor_ignores_row_part() {
    // Only the column part of the factor is the duplication count; a row part
    // (`<n>.<n>*`) is ignored, matching Asciidoctor. So `2.3*` duplicates the
    // cell twice (not six times), and each clone keeps a rowspan of 1.
    let table = parse_table("[cols=\"4*\"]\n|===\n2.3*|a |b |c\n|===");
    let cells = table.body_rows()[0].cells();
    assert_eq!(cells.len(), 4);
    assert_eq!(cells[0].rowspan(), 1);
    assert_eq!(
        row_text(&table.body_rows()[0]),
        vec![
            "a".to_string(),
            "a".to_string(),
            "b".to_string(),
            "c".to_string()
        ]
    );
}

#[test]
fn duplication_factor_of_zero_drops_the_cell() {
    // A duplication factor of zero (`0*`) clones the cell zero times, dropping
    // it entirely; the following cells flow normally into the grid.
    // Matching Asciidoctor, `0*|x |a |b |c` yields a single row of `a`,
    // `b`, `c`.
    let table = parse_table("[cols=\"3*\"]\n|===\n0*|x |a |b |c\n|===");
    let rows: Vec<_> = table.body_rows().iter().map(row_text).collect();
    assert_eq!(
        rows,
        vec![vec!["a".to_string(), "b".to_string(), "c".to_string()]]
    );
}

#[test]
fn duplication_operator_without_factor_is_cell_text() {
    // A duplication operator (`*`) needs a count in front of it. Without one it
    // belongs to the cell's text.
    let table = parse_table("|===\n|a *|b\n| *|c\n|d .*|e\n|===");
    assert_eq!(table.columns().len(), 2);
    let rows: Vec<_> = table.body_rows().iter().map(row_text).collect();
    assert_eq!(rows, [["a *", "b"], ["*", "c"], ["d .*", "e"]]);
}

#[test]
fn huge_duplication_factor_does_not_overallocate() {
    // A duplication factor is an amplifier — `1000000000*` would otherwise
    // materialize a billion cells (a multi-gigabyte allocation). The factor is
    // clamped to `MAX_DUPLICATION_FACTOR` (1,000), so the expansion stays
    // bounded. This is the one place the implementation diverges from
    // Asciidoctor, which would expand the literal factor. The table is
    // built from the clamped cells without hanging or exhausting memory.
    let table = parse_table("|===\n1000000000*|x\n|===");
    let total: usize = table.body_rows().iter().map(|r| r.cells().len()).sum();
    assert_eq!(total, 1_000);
    assert_eq!(row_text(&table.body_rows()[0])[0], "x".to_string());
}

/// Parse `source` as a single block, returning the [`TableBlock`] it produced
/// and the warnings reported while parsing it.
fn parse_table_with_warnings(source: &str) -> (TableBlock<'_>, Vec<crate::warnings::Warning<'_>>) {
    let mut parser = Parser::default();
    let maw = Block::parse(Span::new(source), &mut parser);
    match maw.item.unwrap().item {
        Block::Table(table) => (table, maw.warnings),
        other => panic!("expected a table block, got {other:?}"),
    }
}

/// Return the source text of every
/// [`TableColumnCountClamped`](crate::warnings::WarningKind::TableColumnCountClamped)
/// warning, asserting that each one names the 1,000-column limit.
fn column_clamp_sources<'src>(warnings: &[crate::warnings::Warning<'src>]) -> Vec<&'src str> {
    warnings
        .iter()
        .filter_map(|w| match w.kind {
            crate::warnings::WarningKind::TableColumnCountClamped { limit } => {
                assert_eq!(limit, 1_000);
                Some(w.location.data())
            }

            _ => None,
        })
        .collect()
}

#[test]
fn huge_cols_count_is_clamped_issue_1444() {
    // Regression test for #1444: the deprecated single-integer `cols` form
    // materializes one column per count before any row is read, so this
    // 30-byte table used to allocate about 1.4 GB. The count is clamped to
    // `MAX_COLUMNS` (1,000) with a warning pointing at the attribute list.
    let (table, warnings) = parse_table_with_warnings("[cols=\"88888881\"]\n|===\n|a\n|===");
    assert_eq!(table.columns().len(), 1_000);
    assert_eq!(column_clamp_sources(&warnings), vec!["cols=\"88888881\""]);
}

#[test]
fn huge_cols_multiplier_is_clamped_issue_1444() {
    // Regression test for #1444: a `<n>*` multiplier in `cols` is clamped the
    // same way as the single-integer form.
    let (table, warnings) = parse_table_with_warnings("[cols=\"88888881*\"]\n|===\n|a\n|===");
    assert_eq!(table.columns().len(), 1_000);
    assert_eq!(column_clamp_sources(&warnings), vec!["cols=\"88888881*\""]);

    // An absurdly large multiplier that doesn't parse as a number falls back
    // to a count of 1 and is not clamped.
    let (table, warnings) =
        parse_table_with_warnings("[cols=\"99999999999999999999999*\"]\n|===\n|a\n|===");
    assert_eq!(table.columns().len(), 1);
    assert!(column_clamp_sources(&warnings).is_empty());
}

#[test]
fn cols_multipliers_are_clamped_in_total_issue_1444() {
    // Regression test for #1444: the limit applies to the total across all of
    // the specifiers, not to each multiplier alone. The first 600 columns
    // carry the first spec; only 400 of the second spec's columns fit, and the
    // trailing spec is dropped entirely.
    let (table, warnings) = parse_table_with_warnings("[cols=\"600*a,600*h,e\"]\n|===\n|a\n|===");

    let columns = table.columns();
    assert_eq!(columns.len(), 1_000);
    assert_eq!(columns[599].style(), ColumnStyle::AsciiDoc);
    assert_eq!(columns[600].style(), ColumnStyle::Header);
    assert_eq!(columns[999].style(), ColumnStyle::Header);
    assert_eq!(
        column_clamp_sources(&warnings),
        vec!["cols=\"600*a,600*h,e\""]
    );
}

#[test]
fn cols_at_the_limit_is_not_clamped() {
    // Exactly `MAX_COLUMNS` columns is allowed and reports no warning, in
    // each of the forms the `cols` attribute accepts.
    for source in [
        "[cols=\"1000\"]\n|===\n|a\n|===",
        "[cols=\"1000*\"]\n|===\n|a\n|===",
        "[cols=\"999*,1\"]\n|===\n|a\n|===",
    ] {
        let (table, warnings) = parse_table_with_warnings(source);
        assert_eq!(table.columns().len(), 1_000, "{source}");
        assert!(column_clamp_sources(&warnings).is_empty(), "{source}");
    }
}

#[test]
fn huge_cols_count_on_data_table_is_clamped_issue_1444() {
    // Regression test for #1444: a CSV table takes its column count from the
    // same clamped `cols` value.
    let (table, warnings) =
        parse_table_with_warnings("[format=csv,cols=\"88888881\"]\n|===\na\n|===");
    assert_eq!(table.columns().len(), 1_000);
    assert_eq!(column_clamp_sources(&warnings).len(), 1);
}

#[test]
fn huge_first_row_colspan_is_clamped_issue_1444() {
    // Regression test for #1444: without a `cols` attribute the column count
    // comes from the first row, where a span counts as that many columns. The
    // count is clamped, and the spanning cell (whose own span is clamped for
    // the grid walk) still fills the first row exactly. Its reported colspan
    // keeps the literal parsed value.
    let (table, warnings) = parse_table_with_warnings("|===\n88888881+|a\n|b\n|===");
    assert_eq!(table.columns().len(), 1_000);
    assert_eq!(column_clamp_sources(&warnings), vec!["88888881+|a"]);

    let rows = table.body_rows();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].cells().len(), 1);
    assert_eq!(rows[0].cells()[0].colspan(), 88_888_881);
}

#[test]
fn colspan_just_past_cols_limit_still_overruns() {
    // Clamping a column span for the grid walk must not let a span wider than
    // the table pass as one that fits: with 1,000 columns from `cols`, a
    // `1001+` cell still overruns, so its row is dropped with a warning. The
    // following row stays aligned to the grid.
    let (table, warnings) =
        parse_table_with_warnings("[cols=\"1000\"]\n|===\n1001+|a\n1000+|b\n|===");

    assert!(warnings.iter().any(|w| matches!(
        w.kind,
        crate::warnings::WarningKind::TableCellExceedsColumnCount
    )));
    assert!(column_clamp_sources(&warnings).is_empty());

    let rows = table.body_rows();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].cells()[0].colspan(), 1_000);
}

#[test]
fn huge_colspan_with_small_cols_still_overruns() {
    // A span far wider than the table, which the grid walk clamps to bound its
    // arithmetic, overruns a two-column table just as the literal span would.
    let (table, warnings) =
        parse_table_with_warnings("[cols=\"2*\"]\n|===\n88888881+|a\n|b |c\n|===");

    assert!(warnings.iter().any(|w| matches!(
        w.kind,
        crate::warnings::WarningKind::TableCellExceedsColumnCount
    )));

    let rows: Vec<_> = table.body_rows().iter().map(row_text).collect();
    assert_eq!(rows, vec![vec!["b".to_string(), "c".to_string()]]);
}

#[test]
fn first_row_column_count_does_not_overflow_issue_1444() {
    // Regression test for #1444: a span near `usize::MAX` alongside further
    // cells must not overflow the column count; it saturates and is clamped.
    let source = format!("|===\n{}+|a 2*|b\n|===", usize::MAX);
    let (table, warnings) = parse_table_with_warnings(&source);
    assert_eq!(table.columns().len(), 1_000);
    assert_eq!(column_clamp_sources(&warnings).len(), 1);
}

#[test]
fn first_row_duplication_total_is_clamped_issue_1444() {
    // Regression test for #1444: each duplication factor is already capped at
    // 1,000, but several duplicated cells on the first row sum past the column
    // limit, so the total is clamped as well.
    let (table, warnings) = parse_table_with_warnings("|===\n1000*|a 1000*|b\n|===");
    assert_eq!(table.columns().len(), 1_000);
    assert_eq!(column_clamp_sources(&warnings).len(), 1);
    assert_eq!(table.body_rows().len(), 2);
}

#[test]
fn huge_cols_count_on_nested_table_is_clamped_issue_1444() {
    // Regression test for #1444: the minimized fuzzer input, where the huge
    // `cols` count sits on a table nested in an AsciiDoc (`a`) cell.
    let doc = Parser::default().parse(
        "[cols=\"1,2a\"]\n|===\n|Normal cell\n|Cell with neste*d table\n[cols=\"88888881\"]\n!===\n!Nested table cell 1 !Nested tabithcell 2\n!===\n|===",
    );

    assert!(doc.warnings().any(|w| matches!(
        w.kind,
        crate::warnings::WarningKind::TableColumnCountClamped { limit: 1_000 }
    )));
}

// The `format` attribute selects the data format, and an unrecognized value
// falls back to PSV. (Exercises `resolve_data_format`, including its
// unrecognized-value arm.)
#[test]
fn data_format_attribute_recognizes_each_value() {
    assert_eq!(
        parse_table("|===\n|a |b\n|===").data_format(),
        DataFormat::Psv
    );
    assert_eq!(
        parse_table("[format=psv]\n|===\n|a |b\n|===").data_format(),
        DataFormat::Psv
    );
    assert_eq!(
        parse_table("[format=csv]\n|===\na,b\n|===").data_format(),
        DataFormat::Csv
    );
    assert_eq!(
        parse_table("[format=tsv]\n|===\na\tb\n|===").data_format(),
        DataFormat::Tsv
    );
    assert_eq!(
        parse_table("[format=dsv]\n|===\na:b\n|===").data_format(),
        DataFormat::Dsv
    );
}

/// Parse `source` as a document that holds only a table, and return the text of
/// each of its body rows and the line and message of each warning.
fn rows_and_warnings(source: &str) -> (Vec<Vec<String>>, Vec<(usize, String)>) {
    let doc = Parser::default().parse(source);

    let Some(Block::Table(table)) = doc.child_blocks().next() else {
        panic!("expected a table block");
    };

    (
        table.body_rows().iter().map(row_text).collect(),
        doc.warnings()
            .map(|warning| (warning.location.line(), warning.kind.to_string()))
            .collect(),
    )
}

#[test]
fn unrecognized_data_format_is_reported_and_read_as_psv() {
    for (source, format) in [
        ("[format=bogus]\n|===\n|a |b\n|===", "bogus"),
        ("[format=CSV]\n|===\n|a |b\n|===", "CSV"),
        // The format that the delimiter stands for isn't used either.
        ("[format=bogus]\n,===\n|a |b\n,===", "bogus"),
    ] {
        assert_eq!(
            rows_and_warnings(source),
            (
                vec![vec!["a".to_owned(), "b".to_owned()]],
                vec![(2, format!("illegal table format: {format}"))]
            ),
            "{source}"
        );
    }
}

#[test]
fn incomplete_last_row_of_a_data_table_is_dropped_and_reported() {
    for source in [
        ",===\na,b,c\nd,e\n,===",
        ":===\na:b:c\nd:e\n:===",
        "[format=tsv]\n|===\na\tb\tc\nd\te\n|===",
    ] {
        let (rows, warnings) = rows_and_warnings(source);
        let line = if source.starts_with('[') { 4 } else { 3 };

        assert_eq!(rows, [["a", "b", "c"]], "{source}");
        assert_eq!(
            warnings,
            [(
                line,
                "dropping cells from incomplete row; detected end of table".to_owned()
            )],
            "{source}"
        );
    }

    // Cells flow into complete rows, so only the total counts.
    let (rows, warnings) = rows_and_warnings("[cols=2*]\n,===\na,b,c\nd\n,===");
    assert_eq!(rows, [["a", "b"], ["c", "d"]]);
    assert_eq!(warnings, []);
}

#[test]
fn widths_beside_an_autowidth_column_must_not_exceed_100_percent() {
    let warnings = |cols: &str| -> Vec<(usize, String)> {
        Parser::default()
            .parse(&format!("[cols=\"{cols}\"]\n|===\n|a |b |c\n|==="))
            .warnings()
            .map(|warning| (warning.location.line(), warning.kind.to_string()))
            .collect()
    };

    assert_eq!(
        warnings("~,60,60"),
        [(
            1,
            "total column width must not exceed 100% when using autowidth columns; got 120%"
                .to_owned()
        )]
    );
    assert_eq!(warnings("~,60,40"), []);

    // As in Asciidoctor, the `autowidth` option on the table makes no
    // difference to that.
    let doc = Parser::default().parse("[%autowidth,cols=\"~,60,60\"]\n|===\n|a |b |c\n|===");
    assert_eq!(doc.warnings().count(), 1);

    // Without such a column, the widths are proportions.
    assert_eq!(warnings("60,60,60"), []);
}

// A CSV value whose opening double quote is never closed keeps the quote and is
// treated as literal text, matching Asciidoctor
// (`buffer_has_unclosed_quotes?`).
#[test]
fn csv_unclosed_quote_is_literal() {
    let table = parse_table("[format=csv]\n|===\nx,\"unterminated\n|===");
    assert_eq!(table.columns().len(), 2);
    assert_eq!(row_text(&table.body_rows()[0]), ["x", "\"unterminated"]);

    // A bare leading quote leaves the value unclosed, so the following
    // separator is absorbed into the (single) cell rather than ending it.
    let table = parse_table("[format=csv]\n|===\n\",a\n|===");
    assert_eq!(table.columns().len(), 1);
    assert_eq!(row_text(&table.body_rows()[0]), ["\",a"]);
}

#[test]
fn csv_lone_quote_is_unclosed_and_empty_with_warning() {
    // A cell that is a single bare quote is an unclosed, empty quoted value: it
    // is set to empty and an error is logged (matching Asciidoctor).
    let mut parser = Parser::default();
    let maw = Block::parse(Span::new("[format=csv]\n|===\n\"\n|==="), &mut parser);

    assert!(maw.warnings.iter().any(|w| matches!(
        w.kind,
        crate::warnings::WarningKind::TableCsvDataHasUnclosedQuote
    )));

    let table = match maw.item.unwrap().item {
        Block::Table(table) => table,
        other => panic!("expected a table block, got {other:?}"),
    };
    assert_eq!(table.columns().len(), 1);
    assert_eq!(row_text(&table.body_rows()[0]), [""]);
}

// A CSV value with characters after its closing quote is not a properly
// enclosed value, so it (and any separators it spans) are taken literally as
// one cell.
#[test]
fn csv_text_after_closing_quote_is_literal() {
    let table = parse_table("[format=csv]\n|===\n\"abc\"x,d\n|===");
    assert_eq!(table.columns().len(), 1);
    assert_eq!(row_text(&table.body_rows()[0]), ["\"abc\"x,d"]);
}

// An escaped double quote (`""`) collapses to a single `"`, whether the value
// is enclosed in quotes or not.
#[test]
fn csv_escaped_quotes_collapse() {
    let table = parse_table("[format=csv]\n|===\n\"a\"\"b\",a\"\"b\n|===");
    assert_eq!(table.columns().len(), 2);
    assert_eq!(row_text(&table.body_rows()[0]), ["a\"b", "a\"b"]);

    // An odd run of trailing quotes still leaves the value unclosed, so the
    // separator is absorbed and the quotes are only collapsed.
    let table = parse_table("[format=csv]\n|===\n\"a\"\",b\n|===");
    assert_eq!(table.columns().len(), 1);
    assert_eq!(row_text(&table.body_rows()[0]), ["\"a\",b"]);
}

// A trailing separator produces an empty cell at the end of the row
// (Asciidoctor preserves it), so the row's column count includes that empty
// cell.
#[test]
fn csv_trailing_separator_keeps_empty_cell() {
    let table = parse_table("[format=csv]\n|===\na,b,\nc,d,e\n|===");
    assert_eq!(table.columns().len(), 3);
    assert_eq!(row_text(&table.body_rows()[0]), ["a", "b", ""]);
    assert_eq!(row_text(&table.body_rows()[1]), ["c", "d", "e"]);
}

#[test]
fn asciidoc_cell_in_special_section_numbers_its_own_sections_issue_1488() {
    // Regression test for #1488: an AsciiDoc cell is a nested document, not a
    // subsection of the special section that holds its table, so with a bare
    // `:sectnums:` its own sections are still numbered.
    let doc = Parser::default()
        .parse("= Title\n:sectnums:\n\n[preface]\n== Preface\n\n|===\na|\n== Alpha\n\nx\n|===\n");

    let preface = doc
        .child_blocks()
        .find_map(|block| match block {
            Block::Section(section) => Some(section),
            _ => None,
        })
        .unwrap();

    assert!(preface.section_number().is_none());

    let table = preface
        .child_blocks()
        .find_map(|block| match block {
            Block::Table(table) => Some(table),
            _ => None,
        })
        .unwrap();

    let TableCellContent::AsciiDoc(cell) = table.body_rows()[0].cells()[0].content() else {
        panic!("expected AsciiDoc cell content");
    };

    let alpha = cell
        .blocks()
        .iter()
        .find_map(|block| match block {
            Block::Section(section) => Some(section),
            _ => None,
        })
        .unwrap();

    assert_eq!(alpha.section_number().unwrap().to_string(), "1");
}

mod crlf_line_endings_issue_1601 {
    //! A cell read from a CRLF source has its line endings normalized to LF,
    //! as Asciidoctor's reader removes each line's line ending before the
    //! table is parsed.

    use super::{parse_table, row_text};
    use crate::{
        Parser,
        blocks::{Block, FindBlocks, SimpleBlockStyle, TableCellContent},
    };

    #[test]
    fn default_cell() {
        let table = parse_table("|===\r\n|a\r\nb\r\n|===\r\n");
        assert_eq!(row_text(&table.body_rows()[0]), ["a\nb"]);
    }

    #[test]
    fn header_cell() {
        let table = parse_table("[%header]\r\n|===\r\n|h\r\ni\r\n|b\r\n|===\r\n");
        assert_eq!(row_text(table.header_row().unwrap()), ["h\ni"]);
        assert_eq!(row_text(&table.body_rows()[0]), ["b"]);
    }

    #[test]
    fn literal_cell() {
        let table = parse_table("[cols=1l]\r\n|===\r\n|a\r\nb\r\n|===\r\n");
        assert_eq!(row_text(&table.body_rows()[0]), ["a\nb"]);
    }

    #[test]
    fn literal_cell_strips_leading_blank_lines() {
        // The leading blank lines are stripped but the first content line keeps
        // its indentation.
        let table = parse_table("[cols=1l]\r\n|===\r\n|\r\n\r\n  a\r\nb\r\n|===\r\n");
        assert_eq!(row_text(&table.body_rows()[0]), ["  a\nb"]);
    }

    #[test]
    fn literal_cell_keeps_carriage_return_in_content() {
        // Each line loses exactly one line ending; a carriage return that is
        // not part of a line ending is content and is kept.
        let table = parse_table("[cols=1l]\r\n|===\r\n|a\r\rx\r\nb\r\n|===\r\n");
        assert_eq!(row_text(&table.body_rows()[0]), ["a\r\rx\nb"]);
    }

    #[test]
    fn escaped_separator() {
        let table = parse_table("|===\r\n|a \\| b\r\nc\r\n|===\r\n");
        assert_eq!(row_text(&table.body_rows()[0]), ["a | b\nc"]);
    }

    #[test]
    fn csv_quoted_multiline_value() {
        let table = parse_table("[format=csv]\r\n|===\r\n\"a\r\nb\",c\r\n|===\r\n");
        assert_eq!(row_text(&table.body_rows()[0]), ["a\nb", "c"]);
    }

    #[test]
    fn csv_quoted_multiline_value_with_escaped_quote() {
        let table = parse_table("[format=csv]\r\n|===\r\n\"a\"\"\r\nb\",c\r\n|===\r\n");
        assert_eq!(row_text(&table.body_rows()[0]), ["a\"\nb", "c"]);
    }

    #[test]
    fn asciidoc_cell_with_leading_blank_line_keeps_indentation() {
        // A leading blank line preserves the indentation of the first content
        // line, which is therefore parsed as a literal block.
        let doc = Parser::default().parse("[cols=1a]\r\n|===\r\n|\r\n  indented\r\n|===\r\n");

        let table = doc
            .child_blocks()
            .find_map(|block| match block {
                Block::Table(table) => Some(table),
                _ => None,
            })
            .unwrap();

        match table.body_rows()[0].cells()[0].content() {
            TableCellContent::AsciiDoc(cell) => {
                let blocks = cell.blocks();
                assert_eq!(blocks.len(), 1);
                match &blocks[0] {
                    Block::Simple(block) => {
                        assert_eq!(block.style(), SimpleBlockStyle::Literal);
                    }
                    other => panic!("expected a simple block, got {other:?}"),
                }
            }
            TableCellContent::Simple(_) => panic!("expected AsciiDoc cell content"),
        }
    }
}

/// Line comments inside a table are dropped before the table is read, as
/// Asciidoctor's `read_lines_until(skip_line_comments: true)` does (#1631).
mod line_comments {
    use super::{parse_table, row_text};
    use crate::{
        blocks::{ColumnStyle, TableCellContent},
        tests::prelude::*,
    };

    #[test]
    fn comment_line_is_not_part_of_a_cell() {
        // The commented-out cell neither ends the first cell nor becomes one.
        let table = parse_table("|===\n|a\n//|commented-out cell\n|b\n|===");

        let rows: Vec<_> = table.body_rows().iter().map(row_text).collect();
        assert_eq!(rows, vec![vec!["a".to_string()], vec!["b".to_string()]]);

        // A comment removed at the end of a cell is not part of its source span
        // either.
        let cell = &table.body_rows()[0].cells()[0];
        assert_eq!(cell.span().data(), "a\n");
    }

    #[test]
    fn comment_line_in_an_otherwise_empty_cell() {
        // The text left over is shorter than the comment that was removed.
        let table = parse_table("|===\n|a |b\n\n|\n// comment\n\n|d\n|===");

        let rows: Vec<_> = table.body_rows().iter().map(row_text).collect();
        assert_eq!(rows, [["", "d"]]);

        // A cell of each style that is parsed in its own way.
        for spec in ["", "a", "l"] {
            let source = format!("|===\n|header\n\n{spec}|\n// comment\n\n|===");
            let table = parse_table(&source);
            assert_eq!(table.body_rows().len(), 1, "{spec}");
        }
    }

    #[test]
    fn comment_line_in_an_empty_cell_of_an_unclosed_table() {
        // The shortest input that made a debug build panic (#1831).
        let doc = Parser::default().parse("|===\n|\n//\n\n");
        assert_eq!(doc.child_blocks().count(), 1);
    }

    #[test]
    fn comment_line_in_the_middle_of_a_cell() {
        let table = parse_table("|===\n|one\n// gone\ntwo |b\n|===");

        let rows: Vec<_> = table.body_rows().iter().map(row_text).collect();
        assert_eq!(rows, vec![vec!["one\ntwo".to_string(), "b".to_string()]]);

        // One removed from its middle is part of its source span.
        let cell = &table.body_rows()[0].cells()[0];
        assert_eq!(cell.span().data(), "one\n// gone\ntwo ");
    }

    #[test]
    fn comment_after_first_row_keeps_implicit_header() {
        let table = parse_table("|===\n|a |b\n\n// comment\n|c |d\n|===");

        let header = table.header_row().unwrap();
        assert_eq!(row_text(header), vec!["a".to_string(), "b".to_string()]);

        let rows: Vec<_> = table.body_rows().iter().map(row_text).collect();
        assert_eq!(rows, vec![vec!["c".to_string(), "d".to_string()]]);
    }

    #[test]
    fn comment_before_first_row_keeps_implicit_header() {
        let table = parse_table("|===\n// comment\n|a |b\n\n|c |d\n|===");

        assert!(table.header_row().is_some());
        assert_eq!(table.columns().len(), 2);
        assert_eq!(table.body_rows().len(), 1);
    }

    #[test]
    fn comment_line_in_literal_column() {
        let table = parse_table("[cols=\"1l\"]\n|===\n|a\n// not kept by Asciidoctor\n|===");

        let cell = &table.body_rows()[0].cells()[0];
        assert_eq!(cell.style(), ColumnStyle::Literal);
        assert_eq!(row_text(&table.body_rows()[0]), vec!["a".to_string()]);
    }

    #[test]
    fn comment_block_delimiter_and_triple_slash_lines_are_kept() {
        // Only a line comment (`//` not followed by a third `/`) is dropped.
        let table = parse_table("|===\n|a\n/// x\n|b\n////\n|===");

        let rows: Vec<_> = table.body_rows().iter().map(row_text).collect();
        assert_eq!(
            rows,
            vec![vec!["a\n/// x".to_string()], vec!["b\n////".to_string()]]
        );
    }

    #[test]
    fn comment_line_in_asciidoc_cell_listing_is_dropped() {
        // Even a comment inside a listing block of an AsciiDoc cell is dropped,
        // because the table never hands it to the cell's nested document.
        let doc = Parser::default().parse("|===\na|x\n// c\n----\nfoo\n// comment\n----\n|===");

        assert_css(&doc, "td .listingblock pre", 1);
        assert_rendered_contains(&doc, "foo");
        refute_rendered_contains(&doc, "comment");

        let table = first_table(&doc);
        let TableCellContent::AsciiDoc(cell) = table.body_rows()[0].cells()[0].content() else {
            panic!("expected an AsciiDoc cell");
        };
        assert_eq!(cell.blocks().len(), 2);
    }

    #[test]
    fn comment_lines_in_asciidoc_cell_keep_warning_lines() {
        // A warning from an AsciiDoc cell points at the line it was raised on,
        // even when line comments were removed from the cell above that line.
        let origin_lines = |source: &str| -> Vec<usize> {
            let doc = Parser::default().parse(source);
            doc.warnings()
                .map(|w| w.origin.as_ref().map_or(0, |origin| origin.line))
                .collect()
        };

        assert_eq!(
            origin_lines(":attribute-missing: warn\n\n|===\na|text\n// gone\n{missing}\n|==="),
            vec![6]
        );

        // A comment at the start of the cell, and two in a row.
        assert_eq!(
            origin_lines(
                ":attribute-missing: warn\n\n|===\na|\n// c\n{missing}\n// d\n// e\n\n{missing}\n|==="
            ),
            vec![6, 10]
        );

        // A quoted CSV value that spans the comment.
        assert_eq!(
            origin_lines(
                ":attribute-missing: warn\n\n[format=csv,cols=\"1,1a\"]\n|===\na,\"text\n// gone\n{missing}\"\n|==="
            ),
            vec![7]
        );
    }

    #[test]
    fn comment_line_in_csv_table() {
        // A comment line is dropped from a CSV table, even from inside a quoted
        // value.
        let table = parse_table(",===\n// heading\na,\"b\n// c\nd\"\n,===");

        assert_eq!(table.columns().len(), 2);
        let rows: Vec<_> = table.body_rows().iter().map(row_text).collect();
        assert_eq!(rows, vec![vec!["a".to_string(), "b\nd".to_string()]]);
    }

    #[test]
    fn comment_line_in_dsv_table() {
        let table = parse_table(":===\n// c\na:b\n// d\nc:d\n:===");

        assert_eq!(table.columns().len(), 2);
        let rows: Vec<_> = table.body_rows().iter().map(row_text).collect();
        assert_eq!(
            rows,
            vec![
                vec!["a".to_string(), "b".to_string()],
                vec!["c".to_string(), "d".to_string()]
            ]
        );
    }

    #[test]
    fn comment_line_inside_dsv_value() {
        // A DSV value kept open by an escaped separator at the end of its line
        // runs across a comment line, which is dropped from its text.
        let table = parse_table(":===\na:b\\:\n// c\nc:d\n:===");

        let rows: Vec<_> = table.body_rows().iter().map(row_text).collect();
        assert_eq!(
            rows,
            vec![vec!["a".to_string(), "b:\nc".to_string(), "d".to_string()]]
        );
    }

    fn first_table(doc: &crate::Document) -> &crate::blocks::TableBlock<'_> {
        match doc.child_blocks().next() {
            Some(crate::blocks::Block::Table(table)) => table,
            other => panic!("expected a table, got {other:?}"),
        }
    }
}

/// A table delimiter ends the paragraph or list item text directly above it,
/// like any other block delimiter (#1632).
mod delimiter_ends_paragraph {
    use crate::{
        blocks::{Block, IsBlock},
        tests::prelude::*,
    };

    fn top_level_contexts(source: &str) -> Vec<String> {
        Parser::default()
            .parse(source)
            .child_blocks()
            .map(|b| b.raw_context().to_string())
            .collect()
    }

    #[test]
    fn table_after_paragraph_text() {
        for delimiter in ["|===", ",===", ":===", "!==="] {
            let source = format!("text\n{delimiter}\n|a\n{delimiter}");
            assert_eq!(
                top_level_contexts(&source),
                ["paragraph", "table"],
                "{delimiter}"
            );
        }
    }

    #[test]
    fn table_after_list_item_text() {
        let doc = Parser::default().parse("* item\n|===\n|a\n|===");
        let blocks: Vec<_> = doc.child_blocks().collect();
        assert_eq!(blocks.len(), 2);

        let Block::List(list) = blocks[0] else {
            panic!("expected a list, got {:?}", blocks[0]);
        };
        assert_eq!(list.child_blocks().count(), 1);
        assert!(matches!(blocks[1], Block::Table(_)));
        assert_css(&doc, "li table", 0);
    }

    #[test]
    fn table_after_list_item_and_blank_line() {
        assert_eq!(
            top_level_contexts("* item\n\n|===\n|a\n|==="),
            ["list", "table"]
        );
    }

    #[test]
    fn table_after_description_list_terms() {
        assert_eq!(
            top_level_contexts("term::\n|===\n|a\n|==="),
            ["list", "table"]
        );
        assert_eq!(
            top_level_contexts("term:: desc\n|===\n|a\n|==="),
            ["list", "table"]
        );
    }

    #[test]
    fn table_after_admonition_and_literal_paragraphs() {
        assert_eq!(
            top_level_contexts("NOTE: note\n|===\n|a\n|==="),
            ["admonition", "table"]
        );
        assert_eq!(
            top_level_contexts(" literal\n|===\n|a\n|==="),
            ["paragraph", "table"]
        );
    }
}

/// An escaped separator loses its backslash in every cell style, an AsciiDoc
/// cell included (#1646).
mod escaped_separator {
    use super::row_text;
    use crate::{blocks::TableCellContent, tests::prelude::*};

    #[test]
    fn in_a_listing_in_an_asciidoc_cell() {
        let doc = Parser::default().parse("|===\na|\n----\nls \\| wc\n----\n|===");

        assert_css(&doc, "td .listingblock pre", 1);
        assert_rendered_contains(&doc, "ls | wc");
        refute_rendered_contains(&doc, "\\|");
    }

    #[test]
    fn same_text_in_default_and_asciidoc_cells() {
        let doc = Parser::default().parse("[cols=\"1,1a\"]\n|===\n|x \\| y |x \\| y\n|===");

        let Some(crate::blocks::Block::Table(table)) = doc.child_blocks().next() else {
            panic!("expected a table");
        };
        let cells = table.body_rows()[0].cells();
        let TableCellContent::Simple(content) = cells[0].content() else {
            panic!("expected a simple cell");
        };
        assert_eq!(content.rendered(), "x | y");

        let TableCellContent::AsciiDoc(cell) = cells[1].content() else {
            panic!("expected an AsciiDoc cell");
        };
        assert_eq!(cell.blocks().len(), 1);
        assert_eq!(cell.blocks()[0].rendered_content(), Some("x | y"));

        // The cell's span is still the document text, backslash included.
        assert_eq!(cells[1].span().data(), "x \\| y\n");
    }

    #[test]
    fn in_a_nested_table() {
        // The nested table's own (`!`) separator is unescaped by the nested
        // table; the outer table leaves it alone.
        let doc = Parser::default().parse("|===\na|\n!===\n!a \\! b\n!===\n|===");
        assert_rendered_contains(&doc, "a ! b");
        refute_rendered_contains(&doc, "\\!");
    }

    #[test]
    fn in_a_header_cell() {
        let table = super::parse_table("|===\n|a \\| b\n\n|c\n|===");
        assert_eq!(
            row_text(table.header_row().unwrap()),
            vec!["a | b".to_string()]
        );
    }
}

/// A percentage width can be followed by a style operator (#1647), and an
/// entry that is not a valid column specifier contributes no column (#1652,
/// item 5).
mod column_specifiers {
    use super::parse_table;
    use crate::blocks::{ColumnStyle, HorizontalAlignment, VerticalAlignment};

    #[test]
    fn percentage_width_with_style() {
        let table = parse_table("[cols=\"30%,70%a\"]\n|===\n|x |* item\n|===");

        let columns = table.columns();
        assert_eq!(columns.len(), 2);
        assert_eq!(columns[0].width(), 30);
        assert_eq!(columns[0].style(), ColumnStyle::Default);
        assert_eq!(columns[1].width(), 70);
        assert_eq!(columns[1].style(), ColumnStyle::AsciiDoc);
    }

    #[test]
    fn every_part_of_a_specifier() {
        let table = parse_table("[cols=\"2*>.^3%m,^.1,.>e\"]\n|===\n|a |b |c |d\n|===");

        let columns = table.columns();
        assert_eq!(columns.len(), 4);
        for column in &columns[..2] {
            assert_eq!(column.h_align(), HorizontalAlignment::Right);
            assert_eq!(column.v_align(), VerticalAlignment::Middle);
            assert_eq!(column.width(), 3);
            assert_eq!(column.style(), ColumnStyle::Monospace);
        }

        // A dot directly after a horizontal alignment operator may stand alone.
        assert_eq!(columns[2].h_align(), HorizontalAlignment::Center);
        assert_eq!(columns[2].v_align(), VerticalAlignment::Top);

        assert_eq!(columns[3].h_align(), HorizontalAlignment::Left);
        assert_eq!(columns[3].v_align(), VerticalAlignment::Bottom);
        assert_eq!(columns[3].width(), 1);
        assert_eq!(columns[3].style(), ColumnStyle::Emphasis);
    }

    #[test]
    fn unparseable_entry_is_skipped() {
        let table = parse_table("[cols=\"1,x2,3\"]\n|===\n|a |b\n|===");

        let widths: Vec<_> = table.columns().iter().map(|c| c.width()).collect();
        assert_eq!(widths, [1, 3]);
    }

    #[test]
    fn entries_that_contribute_no_column() {
        // `1A` (an uppercase style), `%` (a percent sign with no width), `*`
        // (a multiplier with no count), and `0*` (a count of zero) all
        // contribute nothing.
        for cols in ["1A,2", "%,2", "*,2", "0*,2"] {
            let source = format!("[cols=\"{cols}\"]\n|===\n|a\n|===");
            let table = parse_table(&source);
            let widths: Vec<_> = table.columns().iter().map(|c| c.width()).collect();
            assert_eq!(widths, [2], "{cols}");
        }
    }

    #[test]
    fn no_valid_entry_falls_back_to_first_row() {
        let table = parse_table("[cols=\"*\"]\n|===\n|a |b\n|===");
        assert_eq!(table.columns().len(), 2);
    }

    #[test]
    fn non_canonical_integer_is_a_specifier() {
        // Only the canonical spelling of an integer is the deprecated column
        // count, so `02` is one column of width 2.
        let table = parse_table("[cols=\"02\"]\n|===\n|a\n|===");
        assert_eq!(table.columns().len(), 1);
        assert_eq!(table.columns()[0].width(), 2);
    }
}

/// The implicit column count comes from the whole first row, even when a cell
/// in it wraps onto the next line (#1649).
mod implicit_column_count {
    use super::{parse_table, parse_table_with_warnings, row_text};
    use crate::warnings::WarningKind;

    #[test]
    fn header_row_that_wraps() {
        let table = parse_table("[%header]\n|===\n|Name |A longer\nheader |Third\n|1 |2 |3\n|===");

        assert_eq!(table.columns().len(), 3);
        assert_eq!(
            row_text(table.header_row().unwrap()),
            vec![
                "Name".to_string(),
                "A longer\nheader".to_string(),
                "Third".to_string()
            ]
        );
        assert_eq!(table.body_rows().len(), 1);
    }

    #[test]
    fn first_line_without_a_separator() {
        let (table, warnings) = parse_table_with_warnings("|===\njunk\n|a |b\n|===");

        assert_eq!(table.columns().len(), 1);
        let rows: Vec<_> = table.body_rows().iter().map(row_text).collect();
        assert_eq!(
            rows,
            vec![
                vec!["junk".to_string()],
                vec!["a".to_string()],
                vec!["b".to_string()]
            ]
        );

        assert_eq!(warnings.len(), 1);
        assert_eq!(warnings[0].kind, WarningKind::TableMissingLeadingSeparator);
    }

    #[test]
    fn cell_that_starts_mid_line_after_a_wrap() {
        // `|b` starts mid-line, so the first row runs until `|c`, which is the
        // first cell to start a line. An indented separator still starts a
        // line.
        let table = parse_table("|===\n|a\nmore |b\n  |c\n|d\n|===");

        assert_eq!(table.columns().len(), 2);
        let rows: Vec<_> = table.body_rows().iter().map(row_text).collect();
        assert_eq!(
            rows,
            vec![
                vec!["a\nmore".to_string(), "b".to_string()],
                vec!["c".to_string(), "d".to_string()]
            ]
        );
    }

    #[test]
    fn first_line_comment() {
        let table = parse_table("|===\n// note\n|a |b\n|c |d\n|===");
        assert_eq!(table.columns().len(), 2);
        assert_eq!(table.body_rows().len(), 2);
    }
}

/// A preprocessor directive on the first line of an AsciiDoc cell is processed
/// (#1651).
mod directive_on_first_line_of_asciidoc_cell {
    use crate::tests::prelude::*;

    #[test]
    fn single_line_conditional() {
        let doc = Parser::default().parse("|===\na|ifdef::backend-html5[yes]\n|===");
        assert_rendered_contains(&doc, "yes");
        refute_rendered_contains(&doc, "ifdef");

        let doc = Parser::default().parse("|===\na|ifndef::backend-html5[no]\n|===");
        refute_rendered_contains(&doc, "no");
        refute_rendered_contains(&doc, "ifndef");
    }

    #[test]
    fn escaped_directive_loses_its_backslash() {
        let doc = Parser::default().parse("|===\na|\\include::foo.adoc[]\n|===");
        assert_rendered_contains(&doc, "include::foo.adoc[]");
        refute_rendered_contains(&doc, "\\include");
    }

    #[test]
    fn directive_on_a_later_line_is_text() {
        // A later line starts a line of the document, so its directive was
        // processed (here: unescaped) there already and is text in the cell.
        let doc = Parser::default()
            .with_safe_mode(SafeMode::Server)
            .parse("|===\na|text\n\\include::foo.adoc[]\n\\ifdef::backend-html5[yes]\n|===");
        assert_rendered_contains(&doc, "text\ninclude::foo.adoc[]\nifdef::backend-html5[yes]");
    }
}

/// Smaller differences from Asciidoctor, from #1652.
mod minor_differences {
    use super::{parse_table, row_text};
    use crate::{blocks::HorizontalAlignment, tests::prelude::*};

    #[test]
    fn literal_cell_has_no_callouts() {
        // Item 1: a literal cell gets only the special-characters substitution.
        let table = parse_table("|===\nl|see <1>\n|===");
        assert_eq!(
            row_text(&table.body_rows()[0]),
            vec!["see &lt;1&gt;".to_string()]
        );
    }

    #[test]
    fn nested_titled_table_is_numbered_first() {
        // Item 2: a table's caption is assigned once its cells are parsed.
        let doc = Parser::default().parse(".Outer\n|===\na|\n.Inner\n!===\n!x\n!===\n|===");
        assert_css(&doc, "caption", 2);
        assert_rendered_contains(&doc, "Table 2. Outer");
        assert_rendered_contains(&doc, "Table 1. Inner");
    }

    #[test]
    fn cell_specifier_with_dangling_dot() {
        // Item 6: `^.` is a horizontal alignment with no vertical alignment.
        let table = parse_table("|===\n^.|a |b\n|===");

        assert_eq!(table.columns().len(), 2);
        let cells = table.body_rows()[0].cells();
        assert_eq!(cells[0].h_align(), HorizontalAlignment::Center);
        assert_eq!(row_text(&table.body_rows()[0]), vec!["a", "b"]);
    }

    #[test]
    fn author_line_in_asciidoc_cell_header() {
        // Item 9: the line below the cell's title is its author line.
        let doc = Parser::default().parse("|===\na|= T\nAuthor Name\n\ntext {author}\n|===");
        assert_css(&doc, "td .paragraph", 1);
        assert_rendered_contains(&doc, "text Author Name");

        // The line below that is its revision line.
        let doc = Parser::default().parse(
            "|===\na|= T\nAuthor Name\nv1.0, 2020-01-01\n\n{author} {revnumber} {revdate}\n|===",
        );
        assert_css(&doc, "td .paragraph", 1);
        assert_rendered_contains(&doc, "Author Name 1.0 2020-01-01");

        // The author attributes stay in the cell.
        let doc = Parser::default().parse("|===\na|= T\nAuthor Name\n|===\n\n{author}");
        assert_rendered_contains(&doc, "{author}");
    }

    #[test]
    fn comment_lines_around_author_line_in_asciidoc_cell() {
        // A comment line in front of the author or revision line is skipped.
        // (The cell comes from an included file, as a comment line written in
        // the table itself never reaches the cell.)
        let handler =
            crate::tests::prelude::inline_file_handler::InlineFileHandler::from_pairs([(
                "cell.adoc",
                "= T\n// one\nAuthor Name\n// two\nv2.0\n\n{author} {revnumber}",
            )]);
        let doc = Parser::default()
            .with_safe_mode(SafeMode::Server)
            .with_include_file_handler(handler)
            .parse("|===\na|include::cell.adoc[]\n|===");
        assert_css(&doc, "td .paragraph", 1);
        assert_rendered_contains(&doc, "Author Name 2.0");
    }

    #[test]
    fn author_line_in_asciidoc_cell_keeps_inherited_author() {
        let doc = Parser::default()
            .parse(":author: Parent\n\n|===\na|= T\nCell Author\n\n{author} {firstname}\n|===");
        assert_css(&doc, "td .paragraph", 1);
        assert_rendered_contains(&doc, "Parent Parent");
    }

    #[test]
    fn asciidoc_cell_header_lines_keep_each_inherited_attribute() {
        // Each attribute an author or revision line sets is kept, one by one,
        // when the cell inherits it, as in Asciidoctor.
        let doc = Parser::default().parse(
            ":revnumber: Parent\n:firstname: Pfirst\n\n|===\na|= T\nCell Author\nv2.0, 2020-01-01\n\n{revnumber} {revdate} {firstname} {author} {lastname}\n|===",
        );
        assert_css(&doc, "td .paragraph", 1);
        assert_rendered_contains(&doc, "Parent 2020-01-01 Pfirst Cell Author Author");

        // An inherited `author` alone doesn't keep the cell's author line from
        // setting the other author attributes.
        let doc = Parser::default().parse(
            "Intro\n\n:author: Par Ent\n\n|===\na|= T\nCell Author\n\nA={author} F={firstname} L={lastname} S={authors}\n|===",
        );
        assert_rendered_contains(&doc, "A=Par Ent F=Cell L=Author S=Cell Author");

        // An attribute set through the API is kept too.
        let doc = Parser::default()
            .with_intrinsic_attribute("revnumber", "9.9", ModificationContext::ApiOnly)
            .parse("|===\na|= T\nCell Author\nv2.0\n\n{revnumber}\n|===");
        assert_css(&doc, "td .paragraph", 1);
        assert_rendered_contains(&doc, "9.9");
        refute_rendered_contains(&doc, "2.0");
    }

    #[test]
    fn line_below_asciidoc_cell_title_that_is_not_an_author_line() {
        // A blank line or an attribute entry directly below the title is not
        // an author line. (`noheader` keeps the first row, which the blank line
        // would otherwise make an implicit header, a body row.)
        for source in [
            "[%noheader]\n|===\na|= T\n\ntext\n|===",
            "|===\na|= T\n:x: y\n\ntext {x}\n|===",
        ] {
            let doc = Parser::default().parse(source);
            assert_css(&doc, "td .paragraph", 1);
            assert_rendered_contains(&doc, "text");
        }
    }

    #[test]
    fn dsv_escaped_separator_at_end_of_line() {
        // Item 8: the value stays open across the line end.
        let table = parse_table(":===\na:b\\:\nc:d\n:===");

        assert_eq!(table.columns().len(), 3);
        assert_eq!(row_text(&table.body_rows()[0]), vec!["a", "b:\nc", "d"]);
    }

    #[test]
    fn dsv_escaped_separator_at_end_of_line_before_blank_line() {
        // A blank line closes the value instead (and, here, makes the first row
        // an implicit header).
        let table = parse_table(":===\na:b\\:\n\nc:d\n:===");

        assert_eq!(table.columns().len(), 2);
        assert_eq!(row_text(table.header_row().unwrap()), vec!["a", "b:"]);
        let rows: Vec<_> = table.body_rows().iter().map(row_text).collect();
        assert_eq!(rows, vec![vec!["c", "d"]]);
    }

    #[test]
    fn dsv_escaped_separator_at_end_of_last_line() {
        let table = parse_table(":===\na:b\\:\n:===");

        assert_eq!(row_text(&table.body_rows()[0]), vec!["a", "b:"]);
    }
}

/// The header of an AsciiDoc cell's nested document is read as the header of a
/// top-level document is. Every expectation here is Asciidoctor 2.0.26's.
mod asciidoc_cell_header {
    use crate::{
        blocks::{AsciiDocCell, Block, TableCellContent},
        tests::prelude::*,
    };

    /// What a cell's body reports, to show the attributes its header assigned.
    const REPORT: &str = "A={author} F={firstname} L={lastname} I={authorinitials} S={authors} \
                          C={authorcount} N={revnumber} D={revdate}";

    /// Asserts that the cell of a one-cell table that begins with `header`
    /// reports `expected`, and that no header line is left as a paragraph.
    fn assert_report(header: &str, expected: &str) {
        let source = format!("|===\na|{header}\n\n{REPORT}\n|===");
        let doc = Parser::default().parse(&source);
        assert_css(&doc, "td .paragraph", 1);
        assert_rendered_contains(&doc, expected);
    }

    /// Returns the first cell of the first table among `blocks`, which is to
    /// be an AsciiDoc cell.
    fn first_cell<'a, 'src: 'a>(
        blocks: impl IntoIterator<Item = &'a Block<'src>>,
    ) -> &'a AsciiDocCell<'src> {
        let table = blocks
            .into_iter()
            .find_map(|block| match block {
                Block::Table(table) => Some(table),
                _ => None,
            })
            .unwrap();

        match table.body_rows()[0].cells()[0].content() {
            TableCellContent::AsciiDoc(cell) => cell,
            other => panic!("expected an AsciiDoc cell, got {other:?}"),
        }
    }

    /// Parses `source` and passes the first cell of its first table to `check`.
    fn with_cell(source: &str, check: impl FnOnce(&AsciiDocCell<'_>)) {
        let doc = Parser::default().parse(source);
        check(first_cell(doc.child_blocks()));
    }

    /// Returns the rendered content of the last block of `cell`.
    fn last_text<'a>(cell: &'a AsciiDocCell<'_>) -> &'a str {
        cell.blocks().last().unwrap().rendered_content().unwrap()
    }

    #[test]
    fn entry_above_author_line_keeps_what_it_assigns() {
        // The author and revision lines below an entry are still read. They
        // assign every attribute but the one the entry assigned.
        for (entry, expected) in [
            (
                ":author: Entry Author",
                "A=Entry Author F=Jane L=Doe I=JD S=Jane Doe C=1 N=1.2 D=2024-01-01",
            ),
            (
                ":firstname: Zed",
                "A=Jane Doe F=Zed L=Doe I=JD S=Jane Doe C=1 N=1.2 D=2024-01-01",
            ),
            (
                ":revnumber: 9.9",
                "A=Jane Doe F=Jane L=Doe I=JD S=Jane Doe C=1 N=9.9 D=2024-01-01",
            ),
            // An entry for some other attribute changes nothing.
            (
                ":foo: bar",
                "A=Jane Doe F=Jane L=Doe I=JD S=Jane Doe C=1 N=1.2 D=2024-01-01",
            ),
            // Nor does an entry that is unset again.
            (
                ":author: X\n:!author:",
                "A=Jane Doe F=Jane L=Doe I=JD S=Jane Doe C=1 N=1.2 D=2024-01-01",
            ),
        ] {
            assert_report(
                &format!("= Cell Title\n{entry}\nJane Doe <jane@example.com>\nv1.2, 2024-01-01"),
                expected,
            );
        }
    }

    #[test]
    fn email_entry_above_author_line_keeps_its_value() {
        with_cell(
            "|===\na|= Cell Title\n:email: entry@example.com\nJane Doe <jane@example.com>\n\ntext\n|===",
            |cell| {
                assert_eq!(
                    cell.attribute_value("email").as_str(),
                    Some("entry@example.com")
                );
                assert_eq!(cell.attribute_value("author").as_str(), Some("Jane Doe"));
            },
        );

        // Without the entry, the email is the author line's.
        with_cell(
            "|===\na|= Cell Title\n:author: Entry Author\nJane Doe <jane@example.com>\n\ntext\n|===",
            |cell| {
                assert_eq!(
                    cell.attribute_value("email").as_str(),
                    Some("jane@example.com")
                );
            },
        );
    }

    #[test]
    fn entry_between_author_line_and_revision_line() {
        assert_report(
            "= T\nJane Doe\n:foo: bar\nv1.2, 2024-01-01",
            "A=Jane Doe F=Jane L=Doe I=JD S=Jane Doe C=1 N=1.2 D=2024-01-01",
        );
    }

    #[test]
    fn entry_above_cell_title() {
        // The title need not be the cell's first line.
        assert_report(
            ":author: Entry Author\n= Cell Title\nJane Doe <jane@example.com>",
            "A=Entry Author F=Jane L=Doe I=JD S=Jane Doe C=1 N={revnumber} D={revdate}",
        );

        // It is the cell's title all the same.
        with_cell("|===\na|:showtitle:\n= Cell Title\n\ntext\n|===", |cell| {
            assert_eq!(cell.title(), Some("Cell Title"))
        });
    }

    #[test]
    fn author_entry_below_author_line_replaces_it() {
        assert_report(
            "= T\nJane Doe <jane@example.com>\n:author: Entry Author",
            "A=Entry Author F=Entry L=Author I=EA S=Entry Author C=1 N={revnumber} D={revdate}",
        );
    }

    #[test]
    fn author_entry_that_is_unset_or_replaced_leaves_no_name_parts() {
        // As at the top level, the name parts follow from the `author` entry
        // that is in effect when the cell's header ends.
        assert_report(
            "= T\n:author: Jane Q Doe\n:!author:",
            "A={author} F={firstname} L={lastname} I={authorinitials} S={authors} C=0 N={revnumber} D={revdate}",
        );

        assert_report(
            "= T\n:author: Jane Q Doe\n:author: Cher",
            "A=Cher F=Cher L={lastname} I=C S=Cher C=1 N={revnumber} D={revdate}",
        );

        // Below an author line, the unset entry leaves the line's name parts.
        assert_report(
            "= T\nJane Doe\n:author: Sam Roe\n:!author:",
            "A={author} F=Jane L=Doe I=JD S=Jane Doe C=1 N={revnumber} D={revdate}",
        );
    }

    #[test]
    fn author_line_sets_authorcount() {
        let doc = Parser::default().parse(
            "|===\na|= T\nJane Doe; Sam Roe\n\nC={authorcount} {author_2}\n|===\n\nC={authorcount}",
        );
        assert_rendered_contains(&doc, "C=2 Sam Roe");

        // The count stays in the cell.
        assert_rendered_contains(&doc, "C=0");

        // A cell without an author line has no author.
        let doc = Parser::default().parse("[%noheader]\n|===\na|= T\n\nC={authorcount}\n|===");
        assert_rendered_contains(&doc, "C=0");
    }

    #[test]
    fn inherited_author_outlives_entry_and_author_line() {
        // The cell can change neither the author it inherits nor the name
        // parts that came with it, but its author line is still a header line.
        for parent in [":author: Par Ent\n\n", "= Doc\nPar Ent\n\n"] {
            let source = format!(
                "{parent}|===\na|= Cell Title\n:author: Entry Author\nJane Doe <jane@example.com>\n\n{REPORT}\n|==="
            );

            let doc = Parser::default().parse(&source);
            assert_css(&doc, "td .paragraph", 1);
            assert_rendered_contains(
                &doc,
                "A=Par Ent F=Par L=Ent I=PE S=Par Ent C=1 N={revnumber} D={revdate}",
            );
        }

        // An author line that the inherited authors outnumber leaves their
        // count as it was.
        let doc = Parser::default().parse(
            "= Doc\nPa One; Pa Two\n\n|===\na|= T\nJane Doe\n\nC={authorcount} A={author} F={firstname}\n|===",
        );
        assert_rendered_contains(&doc, "C=2 A=Pa One F=Pa");
    }

    #[test]
    fn entry_cannot_change_what_the_cell_inherits() {
        let doc = Parser::default().parse(
            ":foo: parent\n\n|===\na|= T\n:foo: cell\n:bar: cell\n\n{foo} {bar}\n|===\n\n{foo} {bar}",
        );
        assert_rendered_contains(&doc, "parent cell");
        assert_rendered_contains(&doc, "parent {bar}");

        // An `author` entry that is ignored assigns no name part either, not
        // even one that the cell does not inherit.
        let doc = Parser::default().parse(
            ":author: Madonna\n\n|===\na|= T\n:author: Entry Author\n\n{author} / {firstname} / {lastname} / {authorinitials} / {authors} / {authorcount}\n|===",
        );
        assert_rendered_contains(&doc, "Madonna / Madonna / {lastname} / M / Madonna / 1");

        // An author line below it assigns the parts that the cell lacks.
        let doc = Parser::default().parse(
            ":author: Madonna\n\n|===\na|= T\n:author: Entry Author\nJane Q Doe\n\n{author} / {firstname} / {middlename} / {lastname} / {authorinitials} / {authors} / {authorcount}\n|===",
        );
        assert_rendered_contains(&doc, "Madonna / Madonna / Q / Doe / M / Madonna / 1");
    }

    #[test]
    fn entry_may_change_what_a_cell_may_change() {
        with_cell("|===\na|:doctype: inline\n\ntext\n|===", |cell| {
            assert!(cell.is_inline());
        });
    }

    #[test]
    fn entries_lead_the_cells_blocks() {
        with_cell(
            "|===\na|:above: 1\n= T\nJane Doe\n:below: 2\n\ntext\n|===",
            |cell| {
                let names: Vec<_> = cell
                    .blocks()
                    .iter()
                    .map(|block| match block {
                        Block::DocumentAttribute(attr) => attr.name().data(),
                        _ => "(other)",
                    })
                    .collect();

                assert_eq!(names, ["above", "below", "(other)"]);
            },
        );
    }

    #[test]
    fn cell_does_not_inherit_document_title() {
        for (cell, in_cell) in [
            ("text", "T={doctitle}"),
            ("= Cell", "T=Cell"),
            (":doctitle: Entry", "T=Entry"),
        ] {
            let source =
                format!("= Doc\n\n|===\na|{cell}\n\nT={{doctitle}}\n|===\n\nafter T={{doctitle}}");
            let doc = Parser::default().parse(&source);
            assert_rendered_contains(&doc, in_cell);

            // The enclosing document has its title back after the table.
            assert_rendered_contains(&doc, "after T=Doc");
        }
    }

    #[test]
    fn doctitle_entry_below_a_title_that_empties_it_is_undone() {
        // As in the header of a top-level document, an entry below the cell's
        // title that leaves `doctitle` empty or unset does not stand. Each
        // expectation is Asciidoctor's.
        for entry in [":doctitle:", ":!doctitle:"] {
            let source = format!(
                "= Doc\n\n|===\na|= Cell\n{entry}\n\nT={{doctitle}}\n|===\n\nafter T={{doctitle}}"
            );
            let doc = Parser::default().parse(&source);

            assert_eq!(last_text(first_cell(doc.child_blocks())), "T=Cell");
            assert_eq!(
                doc.child_blocks().last().unwrap().rendered_content(),
                Some("after T=Doc")
            );
        }

        // The title that the enclosing document gets back is still hidden
        // from the cell, and still what a reference to the document shows.
        let doc = Parser::default()
            .parse("= Doc\n:!doctitle:\n\n|===\na|T={doctitle} <<#>>\n|===\n\nafter T={doctitle}");

        assert_eq!(
            last_text(first_cell(doc.child_blocks())),
            r##"T={doctitle} <a href="#">Doc</a>"##
        );
        assert_eq!(
            doc.child_blocks().last().unwrap().rendered_content(),
            Some("after T=Doc")
        );
    }

    #[test]
    fn document_title_set_through_the_api_reaches_the_cell() {
        let doc = Parser::default()
            .with_intrinsic_attribute("doctitle", "From API", ModificationContext::ApiOnly)
            .parse("|===\na|= Cell\n\nT={doctitle}\n|===");
        assert_rendered_contains(&doc, "T=From API");
    }

    #[test]
    fn document_title_locked_through_the_api_is_locked_in_the_cell() {
        // A `doctitle` that the API leaves unset or empty, and closes to the
        // document, reaches the cell as the API left it, not with the title
        // that the enclosing document's title line gave it since. The cell's
        // own title line assigns it; an entry in the cell does not.
        for (locked, untitled) in [(None, "T={doctitle}"), (Some(""), "T=")] {
            for (cell, in_cell) in [
                ("text", untitled),
                (":doctitle: Entry", untitled),
                ("= Cell", "T=Cell"),
                ("= Cell\n:doctitle: Entry", "T=Cell"),
            ] {
                let source = format!(
                    "= Doc\n\n|===\na|{cell}\n\nT={{doctitle}}\n|===\n\nafter T={{doctitle}}"
                );

                let mut parser = match locked {
                    Some(value) => Parser::default().with_intrinsic_attribute(
                        "doctitle",
                        value,
                        ModificationContext::ApiOnly,
                    ),
                    None => Parser::default().with_intrinsic_attribute_bool(
                        "doctitle",
                        false,
                        ModificationContext::ApiOnly,
                    ),
                };

                let doc = parser.parse(&source);

                assert_eq!(
                    last_text(first_cell(doc.child_blocks())),
                    in_cell,
                    "{locked:?} {cell:?}"
                );

                // The enclosing document has its title back after the table.
                assert_eq!(
                    doc.child_blocks().last().unwrap().rendered_content(),
                    Some("after T=Doc"),
                    "{locked:?} {cell:?}"
                );
            }
        }
    }

    #[test]
    fn title_attribute_ends_with_the_cells_header() {
        let doc = Parser::default()
            .parse("= Doc\n\n|===\na|= Cell\n:showtitle:\n\nT={doctitle} ({title})\n|===");
        assert_css(&doc, "td h1", 1);
        assert_rendered_contains(&doc, "T=Cell ({title})");
    }

    #[test]
    fn title_markup_is_substituted_in_the_shown_title_only() {
        let source = "|===\na|= Cell *Title*\n:showtitle:\n\nT={doctitle}\n|===";

        with_cell(source, |cell| {
            assert_eq!(cell.title(), Some("Cell <strong>Title</strong>"));
            assert_eq!(last_text(cell), "T=Cell *Title*");
        });

        // The markup is part of the rendered heading.
        let doc = Parser::default().parse(source);
        assert_css(&doc, "td h1 strong", 1);
    }

    #[test]
    fn reference_to_the_document_from_a_cell_names_the_outermost_document() {
        // The cell's own title is not the title of the document that the
        // reference leads to.
        with_cell("= Doc Title\n\n|===\na|= Cell\n\nsee <<#>>\n|===", |cell| {
            assert_eq!(last_text(cell), r##"see <a href="#">Doc Title</a>"##);
        });

        with_cell("|===\na|= Cell\n\nsee <<#>>\n|===", |cell| {
            assert_eq!(last_text(cell), r##"see <a href="#">[^top]</a>"##);
        });

        // The same holds in a cell of a table in a cell, and the enclosing
        // document's title is its own again after the table.
        let doc = Parser::default().parse(
            "= Doc\n\n|===\na|= Outer\n\n!===\na!= Inner\n\nsee <<#>>\n!===\n|===\n\nthen <<#>>",
        );

        let inner = first_cell(first_cell(doc.child_blocks()).blocks());
        assert_eq!(last_text(inner), r##"see <a href="#">Doc</a>"##);

        assert_eq!(
            doc.child_blocks().last().unwrap().rendered_content(),
            Some(r##"then <a href="#">Doc</a>"##)
        );
    }

    #[test]
    fn reference_to_the_document_from_a_cell_names_its_title() {
        // What the reference shows is the title of the outermost document,
        // with its markup, and not that document's `doctitle` attribute,
        // which an entry in the body has changed here. Each expectation is
        // Asciidoctor's.
        with_cell(
            "= T\n\n:doctitle: Body\n\n|===\na|see <<#>>\n|===",
            |cell| {
                assert_eq!(last_text(cell), r##"see <a href="#">T</a>"##);
            },
        );

        with_cell("= *T*\n\n|===\na|see <<#>>\n|===", |cell| {
            assert_eq!(
                last_text(cell),
                r##"see <a href="#"><strong>T</strong></a>"##
            );
        });
    }

    #[test]
    fn cell_doctitle_defaults_to_the_title_attribute() {
        // A cell's header with no title line leaves the cell's `doctitle` to
        // default from the `title` attribute, as a document's does. Each
        // expectation is Asciidoctor's.
        for (source, expected) in [
            ("|===\na|:title: Ti\n\nx{doctitle}x\n|===", "xTix"),
            ("= Doc\n\n|===\na|:title: Ti\n\nx{doctitle}x\n|===", "xTix"),
            ("= Doc\n\n|===\na|:title:\n\nx{doctitle}x\n|===", "xx"),
            (
                "= Doc\n\n|===\na|:title: Ti\n:!doctitle:\n\nx{doctitle}x\n|===",
                "xTix",
            ),
            // A `title` that an entry in the document's body sets reaches the
            // cell.
            ("= Doc\n\n:title: Ti\n\n|===\na|x{doctitle}x\n|===", "xTix"),
            // A cell with a title line has its own `doctitle`.
            (
                "= Doc\n\n|===\na|= Cell\n:title: Ti\n\nx{doctitle}x\n|===",
                "xCellx",
            ),
            // With no `title` there is nothing to default from.
            ("= Doc\n\n|===\na|x{doctitle}x\n|===", "x{doctitle}x"),
        ] {
            with_cell(source, |cell| {
                assert_eq!(last_text(cell), expected, "source: {source:?}");
            });
        }

        // The default is the cell's alone: below the table, `doctitle` is
        // the document's again.
        let doc = Parser::default()
            .parse("= Doc\n\n|===\na|:title: Ti\n\nx{doctitle}x\n|===\n\nafter {doctitle}");

        assert_eq!(
            doc.child_blocks()
                .last()
                .and_then(|block| block.rendered_content()),
            Some("after Doc")
        );
    }

    #[test]
    fn cell_doctitle_defaults_to_the_title_attribute_under_an_api_lock() {
        // Asciidoctor: `attributes: { 'doctitle' => nil }`. The cell takes
        // the API's lock, and the default is assigned all the same.
        let mut parser = Parser::default().with_intrinsic_attribute_bool(
            "doctitle",
            false,
            ModificationContext::ApiOnly,
        );
        let doc = parser.parse("= Doc\n\n:title: Ti\n\n|===\na|x{doctitle}x\n|===");

        assert_eq!(last_text(first_cell(doc.child_blocks())), "xTix");
    }

    #[test]
    fn cell_title_from_the_doctitle_attribute_is_converted_as_a_title() {
        // An entry in the cell's header supplies the cell's title, which is
        // converted as a title line is while the attribute stays as written.
        // (`showtitle` has the cell report its title.) Each expectation is
        // Asciidoctor's.
        for source in [
            "|===\na|:doctitle: *Cell*\n:showtitle:\n\nx{doctitle}x\n|===",
            "= Doc\n\n|===\na|:showtitle:\n:doctitle: *Cell*\n\nx{doctitle}x\n|===",
            "= Doc\n\n|===\na|= In\n:doctitle: *Cell*\n:showtitle:\n\nx{doctitle}x\n|===",
        ] {
            with_cell(source, |cell| {
                assert_eq!(
                    cell.title(),
                    Some("<strong>Cell</strong>"),
                    "source: {source:?}"
                );
                assert_eq!(last_text(cell), "x*Cell*x", "source: {source:?}");
            });
        }

        // The cell's title is not the title of the document it is in, which
        // is what a reference to the document shows.
        with_cell(
            "= Doc\n\n|===\na|:doctitle: *Cell*\n\nsee <<#>>\n|===",
            |cell| {
                assert_eq!(last_text(cell), r##"see <a href="#">Doc</a>"##);
            },
        );

        // A title that the outer document takes from its `doctitle` attribute
        // is the one the reference shows, and the cell does not inherit the
        // attribute.
        with_cell(
            "= T\n:doctitle: *Other*\n\n|===\na|<<#>> x{doctitle}x\n|===",
            |cell| {
                assert_eq!(cell.title(), None);
                assert_eq!(
                    last_text(cell),
                    r##"<a href="#"><strong>Other</strong></a> x{doctitle}x"##
                );
            },
        );
    }

    #[test]
    fn id_above_the_cells_title() {
        for anchor in ["[[cid]]", "[#cid]"] {
            let source = format!("|===\na|{anchor}\n= Cell\n:showtitle:\n\ntext\n|===");
            let doc = Parser::default().parse(&source);
            assert_css(&doc, "td h1#cid", 1);
            with_cell(&source, |cell| assert_eq!(cell.id(), Some("cid")));
        }

        // A cell that owns its source (here, for the unescaped separator)
        // reports the ID too.
        let source = "|===\na|[[cid]]\n= Cell \\| More\n:showtitle:\n\ntext\n|===";
        with_cell(source, |cell| {
            assert_eq!(cell.title(), Some("Cell | More"));
            assert_eq!(cell.id(), Some("cid"));
        });

        // The ID does not depend on the title being shown.
        with_cell("|===\na|[[cid]]\n= Cell\n\ntext\n|===", |cell| {
            assert_eq!(cell.title(), None);
            assert_eq!(cell.id(), Some("cid"));
        });

        with_cell("|===\na|= Cell\n\ntext\n|===", |cell| {
            assert_eq!(cell.id(), None);
        });
    }

    #[test]
    fn header_of_a_cell_in_a_cell() {
        let doc = Parser::default().parse(
            "|===\na|= Outer\nOuter Author\n\n!===\na!= Inner\n:author: Inner Entry\nInner Author\n\nI={author} {firstname} {authorcount} {doctitle}\n!===\n\nO={author} {firstname} {authorcount} {doctitle}\n|===",
        );
        assert_rendered_contains(&doc, "I=Outer Author Outer 1 Inner");
        assert_rendered_contains(&doc, "O=Outer Author Outer 1 Outer");
    }

    #[test]
    fn header_of_a_cell_that_no_blank_line_ends() {
        // A third line directly below the title is body text, as at the top
        // level, where the same warning is raised.
        let doc = Parser::default()
            .parse("|===\na|= T\nJane Doe\nv1.0\nmore text\n\nA={author} N={revnumber}\n|===");
        assert_css(&doc, "td .paragraph", 2);
        assert_rendered_contains(&doc, "more text");
        assert_rendered_contains(&doc, "A=Jane Doe N=1.0");

        let kinds: Vec<_> = doc.warnings().map(|warning| &warning.kind).collect();
        assert_eq!(kinds, [&WarningKind::DocumentHeaderNotTerminated]);
    }
}

/// Edge cases of the table reading changed for the issues above.
mod table_text_edge_cases {
    use super::{column_clamp_sources, parse_table, parse_table_with_warnings, row_text};

    #[test]
    fn clamped_column_count_points_at_the_first_rows_line() {
        let (table, warnings) = parse_table_with_warnings("|===\n\n1000*|a 1000*|b\n|===");
        assert_eq!(table.columns().len(), 1_000);
        assert_eq!(column_clamp_sources(&warnings), vec!["1000*|a 1000*|b"]);
    }

    #[test]
    fn zero_or_oversized_column_width_is_the_default() {
        let table = parse_table("[cols=\"0,99999999999999999999999\"]\n|===\n|a |b\n|===");

        let widths: Vec<_> = table.columns().iter().map(|c| c.width()).collect();
        assert_eq!(widths, [1, 1]);
    }

    #[test]
    fn dsv_without_a_final_line_end() {
        let (table, _) = parse_table_with_warnings(":===\na:b\\:");

        assert_eq!(row_text(&table.body_rows()[0]), vec!["a", "b:"]);
    }

    #[test]
    fn dsv_escaped_separator_at_end_of_crlf_line() {
        let table = parse_table(":===\r\na:b\\:\r\nc:d\r\n:===");

        assert_eq!(table.columns().len(), 3);
        assert_eq!(row_text(&table.body_rows()[0]), vec!["a", "b:\nc", "d"]);
    }
}

/// The nested document of an AsciiDoc cell that has a title of its own (#1832).
mod asciidoc_cell_with_title {
    use crate::{
        Parser,
        blocks::{AsciiDocCell, Block, FindBlocks, IsBlock, TableCellContent},
        document::InterpretedValue,
        parser::ModificationContext,
    };

    /// Parses `source` with `parser` and passes the first cell of its first
    /// table to `check`.
    fn with_cell_from(mut parser: Parser, source: &str, check: impl FnOnce(&AsciiDocCell<'_>)) {
        let doc = parser.parse(source);
        let Some(Block::Table(table)) = doc
            .descendant_blocks()
            .find(|block| matches!(block, Block::Table(_)))
        else {
            panic!("expected a table block");
        };

        match table.body_rows()[0].cells()[0].content() {
            TableCellContent::AsciiDoc(cell) => check(cell),
            other => panic!("expected an AsciiDoc cell, got {other:?}"),
        }
    }

    fn with_cell(source: &str, check: impl FnOnce(&AsciiDocCell<'_>)) {
        with_cell_from(Parser::default(), source, check);
    }

    /// Returns the context of each of the cell's blocks.
    fn contexts(cell: &AsciiDocCell<'_>) -> Vec<String> {
        cell.blocks()
            .iter()
            .map(|block| block.raw_context().to_string())
            .collect()
    }

    #[test]
    fn content_above_first_section_is_a_preamble() {
        with_cell(
            "|===\na|\n= Cell Title\n\npreamble para\n\n== Cell Section\n\ncontent\n|===",
            |cell| {
                assert_eq!(contexts(cell), ["preamble", "section"]);

                let preamble: Vec<_> = cell.blocks()[0].child_blocks().collect();
                assert_eq!(preamble.len(), 1);
                assert_eq!(preamble[0].rendered_content(), Some("preamble para"));
            },
        );
    }

    #[test]
    fn header_entries_stay_in_front_of_the_preamble() {
        with_cell(
            "|===\na|\n= Cell Title\n:foo: bar\n\n{foo}\n\n[discrete]\n== Heading\n\n== Section\n\ntext\n|===",
            |cell| {
                assert_eq!(contexts(cell), ["attribute", "preamble", "section"]);
                assert_eq!(cell.blocks()[1].child_blocks().count(), 2);
            },
        );
    }

    #[test]
    fn no_preamble_without_title_section_or_content() {
        for (body, expected) in [
            ("para\n\n== Section\n\ntext", vec!["paragraph", "section"]),
            ("= Cell Title\n\npara", vec!["paragraph"]),
            ("= Cell Title\n\n== Section\n\ntext", vec!["section"]),
        ] {
            with_cell(&format!("|===\na|\n{body}\n|==="), |cell| {
                assert_eq!(contexts(cell), expected, "{body}");
            });
        }
    }

    #[test]
    fn cell_with_book_doctype_has_a_preamble_without_a_section() {
        with_cell(
            "|===\na|\n= Cell Title\n:doctype: book\n\npara\n|===",
            |cell| assert_eq!(contexts(cell), ["attribute", "preamble"]),
        );

        // The cell does not inherit the doctype.
        with_cell(
            "= Outer\n:doctype: book\n\n== Section\n\n|===\na|\n= Cell Title\n\npara\n|===",
            |cell| assert_eq!(contexts(cell), ["paragraph"]),
        );
    }

    #[test]
    fn title_visibility_of_the_enclosing_document_does_not_apply() {
        for entry in [":showtitle:", ":!notitle:", ":notitle:", ":!showtitle:"] {
            with_cell(
                &format!("= Outer\n{entry}\n\n|===\na|\n= Cell Title\n\ncontent\n|==="),
                |cell| {
                    assert_eq!(cell.title(), None, "{entry}");
                    assert!(!cell.has_attribute("showtitle"), "{entry}");
                    assert_eq!(*cell.attribute_value("notitle"), InterpretedValue::Set);
                },
            );
        }
    }

    #[test]
    fn title_visibility_set_through_the_api_does_not_apply() {
        for (name, value) in [("showtitle", true), ("notitle", false)] {
            let parser = Parser::default().with_intrinsic_attribute_bool(
                name,
                value,
                ModificationContext::ApiOnly,
            );

            with_cell_from(
                parser,
                "= Outer\n\n|===\na|\n= Cell Title\n\ncontent\n|===",
                |cell| assert_eq!(cell.title(), None, "{name}"),
            );
        }
    }

    #[test]
    fn cell_can_show_its_own_title() {
        for outer in ["", ":showtitle:\n", ":notitle:\n"] {
            for entry in [":showtitle:", ":!notitle:"] {
                with_cell(
                    &format!("= Outer\n{outer}\n|===\na|\n= Cell Title\n{entry}\n\ncontent\n|==="),
                    |cell| assert_eq!(cell.title(), Some("Cell Title"), "{outer}{entry}"),
                );
            }
        }
    }

    #[test]
    fn title_visibility_of_a_cell_does_not_apply_to_a_cell_nested_in_it() {
        with_cell(
            "|===\na|\n= Cell Title\n:showtitle:\n\n!===\na!\n= Inner\n\ntext\n!===\n|===",
            |cell| {
                assert_eq!(cell.title(), Some("Cell Title"));

                let Some(Block::Table(inner)) = cell.blocks().last() else {
                    panic!("expected a nested table");
                };

                let TableCellContent::AsciiDoc(inner) = inner.body_rows()[0].cells()[0].content()
                else {
                    panic!("expected an AsciiDoc cell");
                };

                assert_eq!(inner.title(), None);
            },
        );
    }

    #[test]
    fn enclosing_document_keeps_its_title_visibility() {
        let doc = Parser::default().parse(
            "= Outer\n:showtitle:\n\n|===\na|ifdef::showtitle[shown]\n|===\n\n{showtitle}x{notitle}",
        );

        assert!(doc.is_attribute_set("showtitle"));
        assert!(!doc.has_attribute("notitle"));

        let blocks: Vec<_> = doc.child_blocks().collect();
        assert_eq!(blocks[1].rendered_content(), Some("x{notitle}"));

        // A directive on the cell's first line sees the attributes of the
        // enclosing document, as in Asciidoctor.
        with_cell(
            "= Outer\n:showtitle:\n\n|===\na|ifdef::showtitle[shown]\n|===",
            |cell| assert_eq!(cell.blocks()[0].rendered_content(), Some("shown")),
        );
    }
}
