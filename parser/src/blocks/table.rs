use std::{borrow::Cow, cell::Cell, collections::VecDeque, ops::Range, sync::Arc};

use self_cell::self_cell;

use crate::{
    HasSpan, Parser, Span,
    attributes::Attrlist,
    blocks::{
        Block, ChildBlocks, CommonMetadata, ContentModel, IsBlock, IsBlockSealed, Preamble,
        SectionNumber, SectionType,
        caption::assign_block_caption,
        metadata::BlockMetadata,
        parse_utils::{normalize_line_endings, parse_blocks_until},
    },
    content::{
        Content, SubstitutionGroup, SubstitutionStep,
        inline_builder::{
            CatalogedAnchors, ResolvedAnchor, leading_source_anchor, register_cataloged_anchors,
            resolve_cataloged_anchors,
        },
    },
    document::{
        FootnoteEntry, Header, InterpretedValue, TocConfig, TocMode, title_refs::ResolvedTitles,
    },
    parser::{
        AttributeValue, DeferredWarning, Fidelity, InlineRenderer, ModificationContext,
        ReferenceResolver, ReferenceWarnings, ResolvedAttributes, SourceLine, SourceMap,
        built_in_attr, built_in_attrs_iter, is_character_replacement,
        preprocessor::preprocess_with_initial_file_name,
    },
    span::{MatchedItem, SpanCursor},
    strings::CowStr,
    warnings::{MatchAndWarnings, Warning, WarningKind},
};

/// Resolve the absolute originating `(file, line)` for a no-output
/// preprocessor-directive warning (a malformed/unterminated conditional or a
/// tag-filter diagnostic) raised while expanding a table cell.
///
/// The warning's deferred `origin` carries a line relative to the cell's inner
/// preprocessing pass — `1` is the cell's first content line. `cell_origin` is
/// that first line's already-resolved location.
///
/// * A `None` deferred origin (e.g. an unresolved include target, located by
///   span instead) stays `None`.
/// * A deferred origin in a *different* file than the cell came from originated
///   in a file the cell *included*; its line is already absolute within that
///   file, so it is kept unchanged.
/// * A deferred origin in the cell's own origin file has a pass-relative line,
///   translated to the cell's absolute location by offsetting from
///   `cell_origin` (line `N` is `N - 1` lines past the cell's first line). This
///   preserves the real line of a directive on a later cell line rather than
///   collapsing it onto the cell's opening line.
fn absolute_cell_directive_origin(
    deferred: Option<SourceLine>,
    cell_origin: Option<&SourceLine>,
) -> Option<SourceLine> {
    let deferred = deferred?;
    match cell_origin {
        Some(cell_origin)
            if deferred.included == cell_origin.included && deferred.file == cell_origin.file =>
        {
            Some(SourceLine {
                line: cell_origin.line + deferred.line.saturating_sub(1),
                ..deferred
            })
        }
        _ => Some(deferred),
    }
}

/// Attributes that an AsciiDoc table cell may modify even when they hold a
/// value inherited from the parent document.
///
/// An AsciiDoc cell inherits the parent's attributes and cannot modify them,
/// but the AsciiDoc specification carves out a handful of exceptions:
/// `doctype`, `toc`, `notitle` (and its complement, `showtitle`), and
/// `compat-mode`. Asciidoctor adds `toc-placement` and `toc-position`, which
/// it derives from `toc`.
const ASCIIDOC_CELL_MODIFIABLE_ATTRIBUTES: &[&str] = &[
    "doctype",
    "toc",
    "toc-placement",
    "toc-position",
    "notitle",
    "showtitle",
    "compat-mode",
];

/// A table is a delimited block that arranges content into a grid of rows and
/// columns.
///
/// A table is introduced by a table delimiter (`|===`, or `!===` for a nested
/// table) and closed by a matching delimiter. By default cells are separated
/// using prefix-separated value (PSV) syntax: the table's cell separator — a
/// vertical bar (`|`) by default — at the start of a line or preceded by
/// whitespace begins a new cell. Cells flow, in document order, into rows whose
/// length is fixed by the number of columns. (The separator defaults to `!`
/// inside a nested table and can be overridden with the `separator` attribute;
/// see below.)
///
/// The number of columns is determined either by the `cols` attribute or,
/// implicitly, by the number of cells in the first row. Without `cols`, the
/// first row ends at the first line end at which a new line starts with a
/// cell, so a first-row cell whose text wraps onto the next line does not cut
/// the row short.
///
/// A line comment (a line that starts with `//` but not `///`) inside a table
/// is dropped before the table is read, whatever the cell's style, as in
/// Asciidoctor.
///
/// # Data formats
///
/// In addition to the default PSV format, a table can be populated from
/// delimiter-separated data with the [`format`](Self::data_format) attribute:
/// `csv` (comma-separated values), `tsv` (tab-separated values), or `dsv`
/// (delimited values, colon-separated by default). The `,===` and `:===`
/// shorthand delimiters select the CSV and DSV formats respectively without an
/// explicit `format` attribute. In a data format the separator is placed
/// *between* values (not in front of each cell) and a cell carries no
/// formatting spec; cell formatting is instead applied per column with the
/// `cols` attribute. See [`DataFormat`] for the parsing rules.
///
/// Column specifier style operators (the `a`, `d`, `e`, `h`, `l`, `m`, and `s`
/// operators) are supported, along with proportional width and the horizontal
/// and vertical alignment operators. Per-cell horizontal and vertical alignment
/// operators are supported and override the column's alignment, and a per-cell
/// style operator (in the last position of the cell specifier) is supported and
/// overrides the column's style. The per-cell span (`+`) operator is supported:
/// a cell can span multiple columns (`<n>+`), multiple rows (`.<n>+`), or a
/// block of both (`<n>.<n>+`). The per-cell duplication (`*`) operator is
/// supported: a cell with a duplication factor (`<n>*`) clones its content and
/// properties into `<n>` consecutive cells.
///
/// Table sizing is supported: the [`width`](Self::width) attribute sets a fixed
/// table width, the `autowidth` option ([`is_autowidth`](Self::is_autowidth))
/// sizes the table and its columns to their content, and an individual column
/// can be made [autowidth](TableColumn::is_autowidth) with the `~` width value.
///
/// Table borders are supported: the [`frame`](Self::frame) attribute controls
/// the border around the table and the [`grid`](Self::grid) attribute controls
/// the borders between cells. Each falls back to a document-level default
/// (`table-frame` / `table-grid`) and then to `all`.
///
/// Zebra striping is supported via the [`stripes`](Self::stripes) attribute,
/// which falls back to the `table-stripes` document attribute and then to
/// `none`.
///
/// Nested tables are supported: an [`AsciiDoc`](ColumnStyle::AsciiDoc) cell may
/// contain its own table. The cell separator defaults to the vertical bar (`|`)
/// but switches to the exclamation mark (`!`) inside an AsciiDoc cell, so a
/// nested table is opened with `!===` and separates its cells with `!`. The
/// `separator` attribute overrides the default separator with an explicit
/// character at any level.
#[derive(Clone, Eq, Hash, PartialEq)]
pub struct TableBlock<'src> {
    columns: Vec<TableColumn>,
    data_format: DataFormat,
    header_row: Option<TableRow<'src>>,
    body_rows: Vec<TableRow<'src>>,
    footer_row: Option<TableRow<'src>>,
    source: Span<'src>,
    meta: CommonMetadata<'src>,
    frame: Frame,
    grid: Grid,
    stripes: Stripes,
}

impl std::fmt::Debug for TableBlock<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TableBlock")
            .field("columns", &self.columns)
            .field("data_format", &self.data_format)
            .field("header_row", &self.header_row)
            .field("body_rows", &self.body_rows)
            .field("footer_row", &self.footer_row)
            .field("source", &self.source)
            .field("title_source", &self.meta.title_source())
            .field("title", &self.meta.title())
            .field("caption", &self.meta.caption())
            .field("number", &self.meta.number())
            .field("frame", &self.frame)
            .field("grid", &self.grid)
            .field("stripes", &self.stripes)
            .field("anchor", &self.meta.anchor())
            .field("anchor_reftext", &self.meta.anchor_reftext())
            .field("attrlist", &self.meta.attrlist())
            .finish()
    }
}

impl<'src> TableBlock<'src> {
    /// Returns a document-order iterator over this table's direct child blocks.
    ///
    /// A table has no direct child blocks: its content lives in cells, and an
    /// AsciiDoc (`a|`) cell is a separate nested document. This iterator is
    /// therefore always empty. To reach the blocks inside AsciiDoc cells, use
    /// [`FindBlocks::find_blocks`](crate::blocks::FindBlocks::find_blocks) with
    /// [`BlockSelector::traverse_documents`](crate::blocks::BlockSelector::traverse_documents).
    pub fn child_blocks(&self) -> ChildBlocks<'_, 'src> {
        ChildBlocks::empty()
    }

    /// Returns the block's title as a mutable [`Content`], if the block has
    /// one.
    ///
    /// This narrow seam exists for the document-order title resolution pass
    /// (see `document::title_refs`), which installs the re-rendered title
    /// after resolving any cross-references embedded in it. All other access
    /// goes through the read-only [`IsBlock::title`]/[`IsBlock::title_content`]
    /// accessors.
    pub(crate) fn title_content_mut(&mut self) -> Option<&mut Content<'src>> {
        self.meta.title_mut()
    }

    /// Returns `true` if `line` is a table delimiter.
    ///
    /// A table delimiter is one of the lead characters `|`, `!`, `,`, or `:`
    /// followed by three or more equals signs (`===`). The lead character also
    /// selects the table's data format and default cell separator:
    ///
    /// * `|===` is the ordinary (PSV) table delimiter.
    /// * `!===` opens a table whose default cell separator is the exclamation
    ///   mark, which lets a nested table be distinguished from the
    ///   `|`-separated table that encloses it.
    /// * `,===` is the shorthand for a CSV table.
    /// * `:===` is the shorthand for a DSV table.
    pub(crate) fn is_table_delimiter(line: &Span<'src>) -> bool {
        let data = line.data();

        // `len() >= 4` plus the leading delimiter character guarantees `rest`
        // holds at least three bytes, so the closure only needs to confirm they
        // are all `=`.
        data.len() >= 4
            && matches!(data.as_bytes().first(), Some(b'|' | b'!' | b',' | b':'))
            && data
                .get(1..)
                .is_some_and(|rest| rest.bytes().all(|b| b == b'='))
    }

    pub(crate) fn parse(
        metadata: &BlockMetadata<'src>,
        parser: &mut Parser,
    ) -> Option<MatchAndWarnings<'src, Option<MatchedItem<'src, Self>>>> {
        let delimiter = metadata.block_start.take_normalized_line();

        if !Self::is_table_delimiter(&delimiter.item) {
            return None;
        }

        let delimiter_text = delimiter.item.data();

        // Find the matching closing delimiter.
        let mut next = delimiter.after;
        let (closing_delimiter, after) = loop {
            if next.is_empty() {
                break (next, next);
            }

            let line = next.take_normalized_line();
            if line.item.data() == delimiter_text {
                break (line.item, line.after);
            }
            next = line.after;
        };

        // The lines between the delimiters, with the table's line comments
        // removed (see [`TableText`]).
        let inside = TableText::new(delimiter.after.trim_remainder(closing_delimiter));

        // The data format governs how the table body is split into cells. It
        // defaults to PSV, but the `format` attribute selects CSV, TSV, or DSV,
        // and the `,===` / `:===` shorthand delimiters select CSV / DSV. The
        // lead character of the delimiter (`delimiter_text`) is passed so the
        // shorthand can be honored.
        let mut warnings: Vec<Warning<'src>> = vec![];
        let data_format = resolve_data_format(metadata, delimiter.item, &mut warnings);

        // The cell separator partitions each row into cells. In PSV it defaults
        // to the vertical bar (`|`), except inside an AsciiDoc table cell — a
        // nested, standalone document — where it defaults to the exclamation
        // mark (`!`) so a nested table is distinguished from the `|`-separated
        // table that encloses it. Each data format has its own default (CSV =
        // comma, TSV = tab, DSV = colon). The `separator` attribute overrides
        // the default; an empty `separator` falls back to the default, and the
        // two-character sequence `\t` is interpreted as a tab.
        let separator = resolve_separator(metadata, parser, data_format);

        // The `cols` attribute, when present, fixes the number of columns and
        // carries the per-column formatting. When it is absent the column count
        // is implicit (resolved per format below).
        //
        // A column count above `MAX_COLUMNS` is clamped (with a warning) so a
        // few bytes such as `cols="100000000"` can't request a multi-gigabyte
        // allocation.
        let cols_attr: Vec<TableColumn> = match metadata
            .attrlist
            .as_ref()
            .and_then(|a| a.named_attribute("cols").map(|attr| (a, attr)))
        {
            Some((attrlist, attr)) => {
                let (columns, clamped) = parse_cols(attr.value());
                if clamped {
                    warnings.push(Warning::new(
                        attrlist.span(),
                        WarningKind::TableColumnCountClamped { limit: MAX_COLUMNS },
                    ));
                }

                // Beside a `~` column, the widths of the others are percentages
                // rather than proportions.
                if columns.iter().any(TableColumn::is_autowidth) {
                    let total = columns
                        .iter()
                        .filter(|column| !column.is_autowidth())
                        .map(TableColumn::width)
                        .fold(0, usize::saturating_add);

                    if total > 100 {
                        warnings.push(Warning::new(
                            attrlist.span(),
                            WarningKind::TableColumnWidthExceedsMaximum { total },
                        ));
                    }
                }

                columns
            }

            None => vec![],
        };

        // The `autowidth` option sizes the table to its content; the columns
        // inherit the setting, so every column becomes autowidth regardless of
        // any proportional width set on its specifier.
        let autowidth = metadata
            .attrlist
            .as_ref()
            .is_some_and(|a| a.has_option("autowidth"));

        // The first row is an (implicit) header row when the line directly
        // after the opening delimiter is non-empty and is itself
        // followed by an empty line. The `header` option forces the
        // same interpretation; the `noheader` option suppresses only
        // the implicit detection, so an explicit `header` still wins
        // when both are present.
        let opts_header = metadata
            .attrlist
            .as_ref()
            .is_some_and(|a| a.has_option("header"));
        let opts_noheader = metadata
            .attrlist
            .as_ref()
            .is_some_and(|a| a.has_option("noheader"));

        // The last row is promoted to a footer row when the `footer` option is
        // set. Unlike the header row, a footer cell is processed with its
        // column's style (it is simply the last body row, relabeled).
        let opts_footer = metadata
            .attrlist
            .as_ref()
            .is_some_and(|a| a.has_option("footer"));

        // The blank line must genuinely exist after the first row; the end of
        // the table (an empty remainder) does not count, so a
        // single-row table is not mistaken for an all-header table.
        let (line1, line2_blank, first_nonblank_after_line1) = {
            let mut lines = text_lines(inside.as_str());
            let line1 = lines.next().unwrap_or_default();
            let line2_blank = lines.clone().next().is_some_and(|l| l.trim().is_empty());
            (line1, line2_blank, lines.find(|l| !l.trim().is_empty()))
        };
        let line1_blank = line1.trim().is_empty();

        // An implicit header additionally requires that the first row be
        // complete on the first line. If the first cell spans multiple
        // lines — for PSV, the first non-blank line after the blank gap
        // continues the cell instead of starting a new one; for
        // CSV/TSV, the first line opens a quoted value that is not
        // closed on that line — there is no implicit header (matching
        // Asciidoctor, which cancels the implicit header in these cases).
        let first_row_complete = match data_format {
            DataFormat::Psv => first_nonblank_after_line1
                .is_none_or(|line| psv_line_starts_cell(line, separator.as_str())),
            DataFormat::Csv | DataFormat::Tsv => !line_has_unclosed_quote(line1),
            DataFormat::Dsv => true,
        };

        let has_header =
            opts_header || (!opts_noheader && !line1_blank && line2_blank && first_row_complete);

        // The `frame` and `grid` attributes control the table's borders, and
        // the `stripes` attribute controls zebra striping. The borders
        // each default to `all` and stripes defaults to `none`; the
        // default can be changed for the whole document with the
        // `table-frame` / `table-grid` / `table-stripes` attribute, and
        // an explicit attribute on the table overrides both. Each value
        // is resolved here (while `parser` is borrowed only immutably)
        // and stored on the block so the accessors need no further
        // document lookup.
        let frame = resolve_table_attribute::<Frame>(metadata, parser, "frame", "table-frame");
        let grid = resolve_table_attribute::<Grid>(metadata, parser, "grid", "table-grid");
        let stripes =
            resolve_table_attribute::<Stripes>(metadata, parser, "stripes", "table-stripes");

        // Split the body into columns and rows according to the data format.
        // PSV walks a grid that honors cell spans and duplication; the data
        // formats (CSV/TSV/DSV) split on a separator with no per-cell spec and
        // flow the values into fixed-width rows.
        let body = TableBody {
            inside,
            separator,
            cols_attr,
            autowidth,
            has_header,
        };
        let (columns, rows) = match data_format {
            DataFormat::Psv => build_psv_table(body, parser, &mut warnings),
            DataFormat::Csv | DataFormat::Tsv | DataFormat::Dsv => {
                build_data_table(body, data_format, parser, &mut warnings)
            }
        };

        // A titled table is given a caption (e.g. "Table 1. ") that a processor
        // prepends to the title, drawn from the `table-caption` attribute
        // (which defaults to "Table"); each such captioned table
        // consumes the next value of a document-wide table counter. An
        // explicit `caption` attribute sets the label verbatim with no
        // number; an explicitly empty `caption` (e.g. `[caption=]`)
        // removes the label entirely. When `table-caption` is unset and
        // no explicit `caption` is given, no caption (and no number) is
        // assigned. See [`assign_block_caption`] for the full,
        // shared rules.
        //
        // The caption is assigned only after the cells have been parsed, as
        // Asciidoctor does, so a titled table nested in an AsciiDoc cell of a
        // titled table takes its number first.
        let caption = assign_block_caption(
            parser,
            "table",
            metadata.attrlist.as_ref(),
            metadata.title.is_some(),
        );
        let number = caption.as_ref().and_then(|caption| caption.number);
        let caption = caption.map(|caption| caption.prefix);

        let mut rows = rows.into_iter();
        let header_row = if has_header { rows.next() } else { None };
        let mut body_rows: Vec<TableRow<'src>> = rows.collect();

        // The footer row, when requested, is the last row of the table. It is
        // moved out of the body so the caller sees it as a distinct footer.
        // When the table has no rows to spare, no footer is produced.
        let footer_row = if opts_footer { body_rows.pop() } else { None };

        let source = metadata
            .source
            .trim_remainder(closing_delimiter.discard_all())
            .trim_trailing_whitespace();

        if closing_delimiter.is_empty() {
            warnings.push(Warning::new(
                delimiter.item,
                WarningKind::UnterminatedDelimitedBlock,
            ));
        }

        Some(MatchAndWarnings {
            item: Some(MatchedItem {
                item: Self {
                    columns,
                    data_format,
                    header_row,
                    body_rows,
                    footer_row,
                    source,
                    meta: CommonMetadata::from_metadata(metadata).with_caption(caption, number),
                    frame,
                    grid,
                    stripes,
                },
                after,
            }),
            warnings,
        })
    }

    /// Returns the caption assigned to this table, if any.
    ///
    /// A titled table is captioned with a label that a processor prepends to
    /// the [`title`](IsBlock::title). By default the label combines the
    /// `table-caption` attribute and an automatically incremented number (e.g.
    /// `"Table 1. "`). An explicit `caption` attribute on the table overrides
    /// this with a verbatim label and no number; an explicitly empty `caption`
    /// (e.g. `[caption=]`) removes the label entirely. The caption is absent
    /// when the table has no title, when `table-caption` has been unset and no
    /// explicit `caption` is given, or when an empty `caption` was supplied.
    pub fn caption(&self) -> Option<&str> {
        self.meta.caption()
    }

    /// Returns the number assigned to this table, if any.
    ///
    /// A titled table for which the `table-caption` attribute is set is
    /// numbered with an automatically incremented, document-wide table counter
    /// (the same number that appears in its [`caption`](Self::caption), e.g.
    /// the `1` in `"Table 1. "`). The number is absent when the table is
    /// not captioned, or when its caption comes from an explicit
    /// (unnumbered) `caption` attribute.
    pub fn number(&self) -> Option<usize> {
        self.meta.number()
    }

    /// Returns the columns of this table.
    pub fn columns(&self) -> &[TableColumn] {
        &self.columns
    }

    /// Returns the [`DataFormat`] used to populate this table.
    ///
    /// The format comes from the `format` attribute on the table (`psv`, `csv`,
    /// `tsv`, or `dsv`) or from a shorthand delimiter (`,===` selects CSV,
    /// `:===` selects DSV). When neither is present the format defaults to
    /// [`DataFormat::Psv`].
    pub fn data_format(&self) -> DataFormat {
        self.data_format
    }

    /// Returns the fixed width of this table, as a percentage of the content
    /// area, when the `width` attribute is set.
    ///
    /// The `width` attribute is an integer percentage from 1 to 100; the
    /// trailing `%` sign is optional (`[width=75%]` and `[width=75]` are
    /// equivalent). A value outside that range, or one that is not an integer,
    /// is ignored and reported as `None`. When the attribute is absent the
    /// table spans the width of the content area and this returns `None`.
    pub fn width(&self) -> Option<usize> {
        let raw = self
            .meta
            .attrlist()
            .and_then(|a| a.named_attribute("width"))?
            .value();

        let raw = raw.strip_suffix('%').unwrap_or(raw);
        match raw.parse::<usize>() {
            Ok(width) if (1..=100).contains(&width) => Some(width),
            _ => None,
        }
    }

    /// Returns `true` if this table carries the `autowidth` option.
    ///
    /// An autowidth table is sized to fit its content rather than spanning the
    /// width of the content area, and each of its [columns](TableColumn) is
    /// likewise [autowidth](TableColumn::is_autowidth).
    pub fn is_autowidth(&self) -> bool {
        self.meta
            .attrlist()
            .is_some_and(|a| a.has_option("autowidth"))
    }

    /// Returns the [`Frame`] that controls the border drawn around this table.
    ///
    /// The frame comes from the `frame` attribute on the table, which accepts
    /// `all`, `ends`, `sides`, or `none`. When the attribute is absent the
    /// value is taken from the `table-frame` document attribute, and when
    /// that too is absent it defaults to [`Frame::All`].
    pub fn frame(&self) -> Frame {
        self.frame
    }

    /// Returns the [`Grid`] that controls the borders drawn between this
    /// table's cells.
    ///
    /// The grid comes from the `grid` attribute on the table, which accepts
    /// `all`, `rows`, `cols`, or `none`. When the attribute is absent the value
    /// is taken from the `table-grid` document attribute, and when that too is
    /// absent it defaults to [`Grid::All`].
    pub fn grid(&self) -> Grid {
        self.grid
    }

    /// Returns the [`Stripes`] that control which rows of this table are shaded
    /// to create a zebra-striping effect.
    ///
    /// The stripes come from the `stripes` attribute on the table, which
    /// accepts `none`, `even`, `odd`, `all`, or `hover`. When the attribute
    /// is absent the value is taken from the `table-stripes` document
    /// attribute, and when that too is absent it defaults to
    /// [`Stripes::None`].
    ///
    /// As a shorthand, a `stripes-<value>` role on the table (e.g.
    /// `[.stripes-even]`) applies the same CSS class directly without setting
    /// the `stripes` attribute. That shorthand does not affect this value
    /// (which remains [`Stripes::None`]); the role is instead reported
    /// among the table's [roles](crate::attributes::Attrlist::roles).
    pub fn stripes(&self) -> Stripes {
        self.stripes
    }

    /// Returns the header row of this table, if one was declared.
    pub fn header_row(&self) -> Option<&TableRow<'src>> {
        self.header_row.as_ref()
    }

    /// Returns the body rows of this table.
    pub fn body_rows(&self) -> &[TableRow<'src>] {
        &self.body_rows
    }

    /// Returns the footer row of this table, if one was declared.
    pub fn footer_row(&self) -> Option<&TableRow<'src>> {
        self.footer_row.as_ref()
    }

    /// Returns this table's cells in reading order: the header row's, the body
    /// rows', and the footer row's.
    pub(crate) fn cells(&self) -> impl Iterator<Item = &TableCell<'src>> {
        self.header_row
            .iter()
            .chain(&self.body_rows)
            .chain(&self.footer_row)
            .flat_map(|row| &row.cells)
    }

    /// Resolves any deferred cross-references in this table's cells.
    pub(crate) fn resolve_references(
        &mut self,
        titles: &ResolvedTitles,
        resolver: &dyn ReferenceResolver,
        renderer: &dyn InlineRenderer,
        warnings: &mut ReferenceWarnings<'src>,
    ) {
        let rows = self
            .header_row
            .iter_mut()
            .chain(self.body_rows.iter_mut())
            .chain(self.footer_row.iter_mut());

        for row in rows {
            for cell in row.cells.iter_mut() {
                cell.resolve_references(titles, resolver, renderer, warnings);
            }
        }
    }
}

impl<'src> IsBlockSealed<'src> for TableBlock<'src> {}

impl<'src> IsBlock<'src> for TableBlock<'src> {
    fn content_model(&self) -> ContentModel {
        ContentModel::Table
    }

    fn raw_context(&self) -> CowStr<'src> {
        "table".into()
    }

    fn title_source(&self) -> Option<Span<'src>> {
        self.meta.title_source()
    }

    fn title(&self) -> Option<&str> {
        self.meta.title().map(Content::rendered_str)
    }

    fn title_content(&self) -> Option<&Content<'src>> {
        self.meta.title()
    }

    // These forward to the inherent `caption()`/`number()` (the documented
    // public accessors) so that the captioned table is reported correctly
    // through the trait interface too — `dyn IsBlock` / generic `T: IsBlock`
    // consumers resolve to these rather than the inherent methods.
    fn caption(&self) -> Option<&str> {
        self.meta.caption()
    }

    fn number(&self) -> Option<usize> {
        self.meta.number()
    }

    fn anchor(&self) -> Option<Span<'src>> {
        self.meta.anchor()
    }

    fn anchor_reftext(&self) -> Option<Span<'src>> {
        self.meta.anchor_reftext()
    }

    fn attrlist(&self) -> Option<&Attrlist<'src>> {
        self.meta.attrlist()
    }
}

impl<'src> HasSpan<'src> for TableBlock<'src> {
    fn span(&self) -> Span<'src> {
        self.source
    }
}

/// A column in a [`TableBlock`].
///
/// A column carries its proportional width, the horizontal and vertical
/// alignment applied to its cells' content, and the [style](ColumnStyle) used
/// to process and render that content.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct TableColumn {
    width: usize,
    autowidth: bool,
    h_align: HorizontalAlignment,
    v_align: VerticalAlignment,
    style: ColumnStyle,
}

impl TableColumn {
    /// Returns the width of this column relative to the other columns in the
    /// table. The default width is `1`.
    ///
    /// This value carries two different meanings depending on the table, and a
    /// caller that resolves columns to final sizes must check which applies:
    ///
    /// * In an ordinary table (no column is [autowidth](Self::is_autowidth)),
    ///   the width is a *proportional* ratio. Each column's share of the table
    ///   is its width divided by the sum of all the column widths, so
    ///   `[cols="1,2,3"]` yields shares of 1/6, 2/6, and 3/6.
    /// * When at least one column in the table is autowidth (its specifier uses
    ///   the special width value `~`), the AsciiDoc specification instead reads
    ///   these widths as literal *percentages* (100-based): in
    ///   `[cols="25,~,~"]` the first column is 25% wide and the `~` columns are
    ///   sized to their content.
    ///
    /// The two cases are distinguished by whether any column in the table is
    /// autowidth, which the caller can test with
    /// `table.columns().iter().any(TableColumn::is_autowidth)`.
    ///
    /// When this column itself is autowidth, this width is not used to size the
    /// column (the column is sized to its content instead). A column made
    /// autowidth by the `~` specifier reports the default width of `1`, but one
    /// that inherits autowidth from the table's `autowidth` option retains
    /// whatever width its specifier set (e.g. `2` for the first column of
    /// `[%autowidth,cols="2,1"]`).
    pub fn width(&self) -> usize {
        self.width
    }

    /// Returns `true` if this column is sized to fit its content rather than to
    /// a proportional width.
    ///
    /// A column is autowidth when its column specifier uses the special width
    /// value `~`, or when the table as a whole carries the `autowidth` option
    /// (in which case every column inherits the setting).
    pub fn is_autowidth(&self) -> bool {
        self.autowidth
    }

    /// Returns the horizontal alignment applied to this column's content.
    ///
    /// The alignment comes from a horizontal alignment operator (`<`, `>`, or
    /// `^`) on the column's specifier and defaults to
    /// [`HorizontalAlignment::Left`].
    pub fn h_align(&self) -> HorizontalAlignment {
        self.h_align
    }

    /// Returns the vertical alignment applied to this column's content.
    ///
    /// The alignment comes from a vertical alignment operator (`.<`, `.>`, or
    /// `.^`) on the column's specifier and defaults to
    /// [`VerticalAlignment::Top`].
    pub fn v_align(&self) -> VerticalAlignment {
        self.v_align
    }

    /// Returns the [style](ColumnStyle) applied to this column's content.
    ///
    /// The style comes from a style operator in the last position of the
    /// column's specifier (`a`, `d`, `e`, `h`, `l`, `m`, or `s`) and defaults
    /// to [`ColumnStyle::Default`].
    pub fn style(&self) -> ColumnStyle {
        self.style
    }
}

impl Default for TableColumn {
    fn default() -> Self {
        Self {
            width: 1,
            autowidth: false,
            h_align: HorizontalAlignment::Left,
            v_align: VerticalAlignment::Top,
            style: ColumnStyle::Default,
        }
    }
}

/// The data format that governs how a [`TableBlock`]'s body is split into
/// cells.
///
/// The format is selected by the `format` attribute (`psv`, `csv`, `tsv`, or
/// `dsv`) or by a shorthand delimiter (`,===` for CSV, `:===` for DSV). The
/// default is [`Psv`](Self::Psv).
///
/// In the PSV format the separator is placed in front of each cell and a cell
/// may carry a formatting spec. In the delimiter-separated formats (CSV, TSV,
/// and DSV) the separator is placed *between* values and a cell carries no
/// spec; cell formatting is applied per column with the `cols` attribute
/// instead. In every delimiter-separated format empty lines are skipped,
/// whitespace surrounding each value is stripped, and a "ragged" table (whose
/// rows do not all have the same number of cells) has its cells flowed into
/// fixed-width rows, dropping any cells left over at the end.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum DataFormat {
    /// Prefix-separated values: the default format. The separator (a vertical
    /// bar, `|`, by default) is placed in front of each cell.
    #[default]
    Psv,

    /// Comma-separated values (the `csv` format). The default separator is a
    /// comma (`,`). Values may be enclosed in double quotes (`"`), within which
    /// the separator and newlines are literal and a double quote is written by
    /// doubling it (`""`); a newline that is not inside a quoted value begins a
    /// new row. Loosely based on RFC 4180.
    Csv,

    /// Tab-separated values (the `tsv` format). Parsed by the same rules as
    /// [`Csv`](Self::Csv), but the default separator is a tab.
    Tsv,

    /// Delimited values (the `dsv` format). The default separator is a colon
    /// (`:`). Unlike CSV and TSV, an enclosing character is not recognized;
    /// instead the separator can be included in a value by escaping it with a
    /// single backslash (`\:`).
    Dsv,
}

/// The style applied to the content of a [column](TableColumn) (and, by
/// extension, to each body cell in that column).
///
/// A style is specified by a style operator in the last position of a column
/// specifier. When no style operator is present, [`Default`](Self::Default) is
/// assigned and the column is processed as paragraph text.
///
/// The style governs both how a cell's content is parsed and how it is
/// rendered: most styles leave the content as inline markup (changing only the
/// surrounding formatting), [`Literal`](Self::Literal) processes the content
/// verbatim, and [`AsciiDoc`](Self::AsciiDoc) parses the content as a nested,
/// standalone AsciiDoc document.
///
/// The verse operator (`v`) recognized by older versions of AsciiDoc has been
/// deprecated and is not modeled here.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum ColumnStyle {
    /// Block elements (lists, delimited blocks, and block macros) are
    /// supported; the content is parsed as a nested, standalone AsciiDoc
    /// document (the `a` operator).
    AsciiDoc,

    /// All of the markup permitted in a paragraph (inline formatting and inline
    /// macros) is supported (the `d` operator). This is the default style,
    /// assigned automatically when no style operator is present.
    #[default]
    Default,

    /// Text is italicized (the `e` operator).
    Emphasis,

    /// The header semantics and styles are applied to the text and cell borders
    /// (the `h` operator).
    Header,

    /// Content is treated as if it were inside a literal block (the `l`
    /// operator).
    Literal,

    /// Text is rendered using a monospace font (the `m` operator).
    Monospace,

    /// Text is bold (the `s` operator).
    Strong,
}

/// The horizontal alignment of a column's content.
///
/// Specified by a horizontal alignment operator at the start of a
/// [column specifier](TableColumn): the less-than sign (`<`) for
/// [`Left`](Self::Left), the greater-than sign (`>`) for
/// [`Right`](Self::Right), and the caret (`^`) for [`Center`](Self::Center).
/// The default is [`Left`](Self::Left).
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum HorizontalAlignment {
    /// Content is aligned to the left side of the column (the `<` operator).
    /// This is the default horizontal alignment.
    Left,

    /// Content is centered horizontally in the column (the `^` operator).
    Center,

    /// Content is aligned to the right side of the column (the `>` operator).
    Right,
}

/// The vertical alignment of a column's content.
///
/// Specified by a vertical alignment operator on a
/// [column specifier](TableColumn), always introduced by a dot (`.`): `.<` for
/// [`Top`](Self::Top), `.>` for [`Bottom`](Self::Bottom), and `.^` for
/// [`Middle`](Self::Middle). The default is [`Top`](Self::Top).
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum VerticalAlignment {
    /// Content is aligned to the top of the column's cells (the `.<` operator).
    /// This is the default vertical alignment.
    Top,

    /// Content is centered vertically in the column's cells (the `.^`
    /// operator).
    Middle,

    /// Content is aligned to the bottom of the column's cells (the `.>`
    /// operator).
    Bottom,
}

/// The border drawn around a [`TableBlock`].
///
/// The frame is set with the `frame` attribute on the table (or, document-wide,
/// the `table-frame` attribute). The default is [`All`](Self::All).
///
/// An unrecognized value falls back to [`All`](Self::All). (Asciidoctor instead
/// passes an unrecognized value straight through to a CSS class, which the
/// stylesheet ignores; this parser models only the four documented values.)
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum Frame {
    /// A border is drawn on every side of the table (the `all` value). This is
    /// the default frame.
    #[default]
    All,

    /// A border is drawn on the top and bottom of the table (the `ends` value).
    ///
    /// The `topbot` value recognized by older versions of AsciiDoc is accepted
    /// as a synonym.
    Ends,

    /// A border is drawn on the left and right sides of the table (the `sides`
    /// value).
    Sides,

    /// No border is drawn around the table (the `none` value).
    None,
}

/// The borders drawn between the cells of a [`TableBlock`].
///
/// The grid is set with the `grid` attribute on the table (or, document-wide,
/// the `table-grid` attribute). The default is [`All`](Self::All).
///
/// An unrecognized value falls back to [`All`](Self::All). (Asciidoctor instead
/// passes an unrecognized value straight through to a CSS class, which the
/// stylesheet ignores; this parser models only the four documented values.)
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum Grid {
    /// A border is drawn between all cells (the `all` value). This is the
    /// default grid.
    #[default]
    All,

    /// A border is drawn between the rows of the table (the `rows` value).
    Rows,

    /// A border is drawn between the columns of the table (the `cols` value).
    Cols,

    /// No border is drawn between the cells (the `none` value).
    None,
}

/// The zebra striping applied to the rows of a [`TableBlock`].
///
/// Striping shades the specified rows with a background color to create a zebra
/// effect. It is set with the `stripes` attribute on the table (or,
/// document-wide, the `table-stripes` attribute). The default is
/// [`None`](Self::None).
///
/// Under the covers, a converter applies the CSS class `stripes-<value>` to the
/// table; the actual shading depends on the stylesheet. As a shorthand, the
/// same class can be applied directly with a role (e.g. `[.stripes-even]`)
/// rather than the `stripes` attribute. A role does not set this value (see
/// [`TableBlock::stripes`]).
///
/// An unrecognized value falls back to [`None`](Self::None). (Asciidoctor
/// instead passes an unrecognized value straight through to a CSS class, which
/// the stylesheet ignores; this parser models only the five documented values.)
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum Stripes {
    /// No rows are shaded (the `none` value). This is the default.
    #[default]
    None,

    /// Even rows are shaded (the `even` value).
    Even,

    /// Odd rows are shaded (the `odd` value).
    Odd,

    /// All rows are shaded (the `all` value).
    All,

    /// The row under the mouse cursor is shaded (the `hover` value). This has
    /// an effect only in HTML output.
    Hover,
}

/// A table-level attribute value ([`Frame`], [`Grid`], or [`Stripes`]) that can
/// be parsed from an attribute value and has a default.
trait TableAttributeValue: Copy + Default {
    /// Parse the value of the table attribute (or its document-level
    /// `table-<name>` counterpart). An unrecognized value yields the default.
    fn from_attr_value(value: &str) -> Self;
}

impl TableAttributeValue for Frame {
    fn from_attr_value(value: &str) -> Self {
        match value.trim() {
            // `topbot` is the older synonym for `ends`.
            "ends" | "topbot" => Frame::Ends,
            "sides" => Frame::Sides,
            "none" => Frame::None,

            // `all` and any unrecognized value.
            _ => Frame::All,
        }
    }
}

impl TableAttributeValue for Grid {
    fn from_attr_value(value: &str) -> Self {
        match value.trim() {
            "rows" => Grid::Rows,
            "cols" => Grid::Cols,
            "none" => Grid::None,

            // `all` and any unrecognized value.
            _ => Grid::All,
        }
    }
}

impl TableAttributeValue for Stripes {
    fn from_attr_value(value: &str) -> Self {
        match value.trim() {
            "even" => Stripes::Even,
            "odd" => Stripes::Odd,
            "all" => Stripes::All,
            "hover" => Stripes::Hover,

            // `none` and any unrecognized value.
            _ => Stripes::None,
        }
    }
}

/// Resolve a table-level attribute ([`Frame`], [`Grid`], or [`Stripes`]).
///
/// An explicit attribute on the table (`attr_name`) wins; otherwise the
/// document-level default (`doc_attr_name`) is consulted; otherwise the value
/// falls back to the type's default.
fn resolve_table_attribute<B: TableAttributeValue>(
    metadata: &BlockMetadata<'_>,
    parser: &Parser,
    attr_name: &str,
    doc_attr_name: &str,
) -> B {
    if let Some(attr) = metadata
        .attrlist
        .as_ref()
        .and_then(|a| a.named_attribute(attr_name))
    {
        B::from_attr_value(attr.value())
    } else if let InterpretedValue::Value(value) = &*parser.attribute_value(doc_attr_name) {
        B::from_attr_value(value)
    } else {
        B::default()
    }
}

/// Resolve the [`DataFormat`] of a table.
///
/// An explicit `format` attribute (`psv`, `csv`, `tsv`, or `dsv`) always wins;
/// any other value of it is reported and read as `psv`, as in Asciidoctor.
/// Without the attribute, the lead character of the delimiter selects the
/// format via its shorthand — `,===` is CSV and `:===` is DSV — and any other
/// delimiter (`|===`, `!===`) is PSV.
fn resolve_data_format<'src>(
    metadata: &BlockMetadata<'src>,
    delimiter: Span<'src>,
    warnings: &mut Vec<Warning<'src>>,
) -> DataFormat {
    if let Some(attr) = metadata
        .attrlist
        .as_ref()
        .and_then(|a| a.named_attribute("format"))
    {
        return match attr.value().trim() {
            "psv" => DataFormat::Psv,
            "csv" => DataFormat::Csv,
            "tsv" => DataFormat::Tsv,
            "dsv" => DataFormat::Dsv,

            format => {
                warnings.push(Warning::new(
                    delimiter,
                    WarningKind::IllegalTableFormat {
                        format: format.to_owned(),
                    },
                ));

                DataFormat::Psv
            }
        };
    }

    match delimiter.data().as_bytes().first() {
        Some(b',') => DataFormat::Csv,
        Some(b':') => DataFormat::Dsv,
        _ => DataFormat::Psv,
    }
}

/// Resolve the cell separator for a table.
///
/// Each [`DataFormat`] supplies a default separator: PSV uses the vertical bar
/// (`|`), except inside an AsciiDoc table cell — a nested, standalone document
/// — where it defaults to the exclamation mark (`!`) so a nested table is
/// distinguished from the `|`-separated table that encloses it; CSV defaults to
/// a comma (`,`), TSV to a tab, and DSV to a colon (`:`). An explicit
/// `separator` attribute on the table overrides the default; an empty
/// `separator` value (e.g. `[separator=]`) falls back to the default. The
/// two-character sequence `\t` in the attribute value is interpreted as a tab,
/// so a tab-separated table can be written `[format=csv,separator=\t]`.
fn resolve_separator(
    metadata: &BlockMetadata<'_>,
    parser: &Parser,
    data_format: DataFormat,
) -> String {
    let default = match data_format {
        DataFormat::Psv => {
            if parser.nested_document_depth > 0 {
                "!"
            } else {
                "|"
            }
        }
        DataFormat::Csv => ",",
        DataFormat::Tsv => "\t",
        DataFormat::Dsv => ":",
    };

    metadata
        .attrlist
        .as_ref()
        .and_then(|a| a.named_attribute("separator"))
        .map(|attr| attr.value())
        .filter(|value| !value.is_empty())
        // The author writes a literal tab as the escape sequence `\t`.
        .map(|value| value.replace("\\t", "\t"))
        .unwrap_or_else(|| default.to_string())
}

/// Finalize a table's columns once the column count is known.
///
/// When the `cols` attribute supplied columns (`cols_attr` is non-empty) they
/// are used as-is; otherwise `ncols` default columns are created. When the
/// table carries the `autowidth` option, every column is made autowidth
/// regardless of the proportional width set on its specifier.
fn finalize_columns(
    cols_attr: Vec<TableColumn>,
    ncols: usize,
    autowidth: bool,
) -> Vec<TableColumn> {
    let mut columns = if cols_attr.is_empty() {
        (0..ncols).map(|_| TableColumn::default()).collect()
    } else {
        cols_attr
    };

    if autowidth {
        for column in columns.iter_mut() {
            column.autowidth = true;
        }
    }

    columns
}

/// The lines between a table's delimiters, with its line comments removed.
///
/// Asciidoctor reads a table's lines with `skip_line_comments`, so a line that
/// starts with `//` (but not `///`) is not part of the table at all: it
/// neither holds cell boundaries nor contributes to a cell's text, whatever the
/// cell's style, and it does not separate the first row from a blank line that
/// follows it. All of the table scanning therefore runs over [`as_str`], the
/// text with those lines taken out, and [`span`] maps a range of that text back
/// to the document.
///
/// [`as_str`]: Self::as_str
/// [`span`]: Self::span
struct TableText<'src> {
    /// Slices the region between the opening and closing delimiters. The cells
    /// are asked for in order, so one cursor that moves forward finds all of
    /// their lines and columns in one scan of the region.
    region: Cell<SpanCursor<'src>>,

    /// The text of the region without its line comments. Borrowed from it
    /// when there are none.
    text: Cow<'src, str>,

    /// One entry per removed line comment, in order: the offset in `text` at
    /// which the line was removed, and the total number of bytes removed up to
    /// and including that line.
    removed: Vec<(usize, usize)>,
}

impl<'src> TableText<'src> {
    fn new(span: Span<'src>) -> Self {
        let data = span.data();
        let mut text = String::new();
        let mut removed: Vec<(usize, usize)> = vec![];
        let mut total_removed = 0;
        let mut kept_from = 0;
        let mut pos = 0;

        for line in data.split_inclusive('\n') {
            if is_line_comment(line) {
                text.push_str(data.get(kept_from..pos).unwrap_or_default());
                total_removed += line.len();
                removed.push((text.len(), total_removed));
                kept_from = pos + line.len();
            }
            pos += line.len();
        }

        let text = if removed.is_empty() {
            Cow::Borrowed(data)
        } else {
            text.push_str(data.get(kept_from..).unwrap_or_default());
            Cow::Owned(text)
        };

        Self {
            region: Cell::new(SpanCursor::new(span)),
            text,
            removed,
        }
    }

    /// Returns the table's text with its line comments removed.
    fn as_str(&self) -> &str {
        &self.text
    }

    /// Returns the text in `range` (offsets into [`as_str`](Self::as_str)).
    fn text(&self, range: Range<usize>) -> &str {
        self.text.get(range).unwrap_or_default()
    }

    /// Returns the number of bytes removed before offset `pos` of the text.
    /// With `past_removal`, a line comment removed exactly at `pos` counts as
    /// before it.
    fn removed_before(&self, pos: usize, past_removal: bool) -> usize {
        let count = self
            .removed
            .partition_point(|&(at, _)| at < pos || (past_removal && at == pos));
        count
            .checked_sub(1)
            .and_then(|last| self.removed.get(last))
            .map_or(0, |&(_, total)| total)
    }

    /// Returns the document span of `range` (offsets into
    /// [`as_str`](Self::as_str)). A line comment removed at the start of the
    /// range is left out of the span, as is one removed at its end; one
    /// removed from its middle is part of it.
    fn span(&self, range: Range<usize>) -> Span<'src> {
        let start = range.start + self.removed_before(range.start, true);
        let end = (range.end + self.removed_before(range.end, false)).max(start);

        let mut region = self.region.get();
        let span = region.slice(start..end);
        self.region.set(region);
        span
    }

    /// Returns the document span of `range` together with the text of the
    /// range when that differs from the span's own text (i.e. when a line
    /// comment was removed from its middle).
    fn content(&self, range: Range<usize>) -> (Span<'src>, Option<String>) {
        let span = self.span(range.clone());
        let text = self.text(range);
        let filtered = (!self.removed.is_empty() && text != span.data()).then(|| text.to_owned());
        (span, filtered)
    }
}

/// Returns `true` when `line` is a line comment that Asciidoctor removes from a
/// table: it starts with `//` but not with `///` (so a comment block delimiter
/// is kept).
fn is_line_comment(line: &str) -> bool {
    line.starts_with("//") && !line.starts_with("///")
}

/// Returns, for each line of a cell's text, the line of `content` (the cell's
/// span in the source it was sliced from) it comes from, counting the first
/// line of `content` as line 1.
///
/// The cell's text is `content` without the line comments the table removed
/// (see [`TableText`]), so a line comment in `content` is skipped. The first
/// line of `content` is never one: it starts at the cell's value, not at the
/// start of a table line.
fn cell_source_lines(content: Span<'_>) -> Vec<usize> {
    content
        .data()
        .split_inclusive('\n')
        .enumerate()
        .filter(|&(index, line)| index == 0 || !is_line_comment(line))
        .map(|(index, _)| index + 1)
        .collect()
}

/// Returns the offset in `content` (a cell's text as written, line comments
/// included) of the byte at `offset` in the cell's text with its line comments
/// removed (see [`cell_source_lines`]). A line comment removed at `offset` is
/// counted as before it.
fn source_offset(content: &str, offset: usize) -> usize {
    let mut kept = 0;
    let mut pos = 0;
    for (index, line) in content.split_inclusive('\n').enumerate() {
        if index == 0 || !is_line_comment(line) {
            if offset < kept + line.len() {
                break;
            }
            kept += line.len();
        }
        pos += line.len();
    }
    pos + offset.saturating_sub(kept)
}

/// Returns an iterator over the lines of `text`, without their line endings.
/// A trailing line ending does not start another (empty) line.
fn text_lines(text: &str) -> impl Iterator<Item = &str> + Clone {
    text.split_inclusive('\n')
        .map(|line| line.trim_end_matches('\n').trim_end_matches('\r'))
}

/// The inputs shared by the PSV and data-format table-body builders.
struct TableBody<'src> {
    /// The region between the opening and closing delimiters.
    inside: TableText<'src>,

    /// The resolved cell separator.
    separator: String,

    /// Columns parsed from the `cols` attribute (empty when the attribute is
    /// absent, in which case the column count is implicit).
    cols_attr: Vec<TableColumn>,

    /// Whether the table carries the `autowidth` option.
    autowidth: bool,

    /// Whether the first row is a header row.
    has_header: bool,
}

/// Build the columns and rows of a PSV (prefix-separated values) table.
///
/// The column count comes from the `cols` attribute (`cols_attr`) or, when that
/// is absent, from the number of column slots in the first row. Cells are
/// then scanned in document order and partitioned into rows by
/// walking the grid: a cell's span (colspan/rowspan) governs how many column
/// slots it occupies, so a column-spanning cell fills its row with fewer cells
/// and a row-spanning cell carries its columns down into the rows below.
///
/// This mirrors Asciidoctor's grid walk. `active_rowspans[k]` records the
/// number of column slots that cells from earlier rows occupy in the row `k`
/// steps ahead of the one being filled; a row closes once its own cells'
/// colspans plus the slots carried into it (`active_rowspans[0]`) reach
/// `ncols`. A cell whose span pushes the row *past* `ncols` overruns the grid:
/// the whole overrunning row is dropped (with a warning), again matching
/// Asciidoctor. A row whose columns are entirely pre-filled by carried slots
/// has no cells of its own to close it, so the next cell overruns and is
/// dropped together with that pre-filled row. A duplicated cell (`<n>*`) is
/// expanded into `<n>` independent cells — each carrying the original's
/// content, alignment, and style — before the grid walk, so each clone occupies
/// its own column slot exactly like an ordinary cell. A duplication factor of
/// zero drops the cell entirely.
fn build_psv_table<'src>(
    body: TableBody<'src>,
    parser: &mut Parser,
    warnings: &mut Vec<Warning<'src>>,
) -> (Vec<TableColumn>, Vec<TableRow<'src>>) {
    let TableBody {
        inside,
        separator,
        cols_attr,
        autowidth,
        has_header,
    } = body;

    let separator = separator.as_str();

    let (scanned, recovered_first_cell) = scan_cells(inside.as_str(), separator);

    // When the column count is implicit, it is the number of column slots in
    // the first row: a cell that spans columns (`<n>+`) counts as `<n>`
    // slots, not one, and a cell duplicated `<n>` times (`<n>*`) counts as
    // `<n>` single-column slots (one per clone). Spans and duplication factors
    // amplify a few source bytes into many columns, so the count is
    // accumulated without overflow and clamped to `MAX_COLUMNS`.
    //
    // The first row ends where a later line starts with a cell (matching
    // Asciidoctor, which closes the first row only once it reaches a line end
    // at a cell boundary). A cell whose text wraps onto the next line
    // therefore doesn't end the row there, and the cells that follow it on
    // that line belong to the first row too. Text in front of the first
    // separator is recovered as a cell of its own (see [`scan_cells`]), so a
    // first line without any separator is a one-cell row.
    let first_row_len = scanned
        .iter()
        .skip(1)
        .position(|cell| cell.starts_line)
        .map_or(scanned.len(), |pos| pos + 1);

    let first_row_cells: usize = scanned
        .iter()
        .take(first_row_len)
        .map(|c| {
            c.spec
                .colspan
                .max(1)
                .saturating_mul(c.spec.repeat.min(MAX_DUPLICATION_FACTOR))
        })
        .fold(0, usize::saturating_add);

    let ncols_clamped = cols_attr.is_empty() && first_row_cells > MAX_COLUMNS;
    if ncols_clamped {
        // The warning points at the line the first row starts on.
        // (`first_row_cells` can only exceed the limit when the row has cells.)
        let data = inside.as_str();
        let first_cell_start = scanned.first().map_or(0, |c| c.range.start);
        let line_start = data
            .get(..first_cell_start)
            .and_then(|before| before.rfind('\n'))
            .map_or(0, |nl| nl + 1);
        let line_end = data
            .get(line_start..)
            .and_then(|from| from.find('\n'))
            .map_or(data.len(), |nl| line_start + nl);
        warnings.push(Warning::new(
            inside.span(line_start..line_end),
            WarningKind::TableColumnCountClamped { limit: MAX_COLUMNS },
        ));
    }

    let ncols = if cols_attr.is_empty() {
        first_row_cells.min(MAX_COLUMNS)
    } else {
        cols_attr.len()
    };

    // The column span used for the grid walk below is clamped to keep the slot
    // arithmetic from overflowing. Normally the clamp is one past `ncols`, so
    // a span wider than the table still overruns it exactly as the literal
    // span would. When the column count itself was clamped, the spans that
    // produced it are clamped to `ncols` instead, so they still fill the row
    // they were counted from. (A cell's reported [`colspan`] keeps the literal
    // parsed value, as its row span does.)
    //
    // [`colspan`]: TableCell::colspan
    let max_colspan = if ncols_clamped { ncols } else { ncols + 1 };

    let columns = finalize_columns(cols_attr, ncols, autowidth);

    if let Some(range) = recovered_first_cell {
        warnings.push(Warning::new(
            inside.span(range),
            WarningKind::TableMissingLeadingSeparator,
        ));
    }

    let raw_cells = scanned
        .into_iter()
        .map(|cell| {
            let (content, filtered) = inside.content(cell.range);
            RawCell {
                spec: cell.spec,
                content,
                filtered,
            }
        })
        .collect();

    let raw_cells = expand_duplicates(raw_cells);

    // A table can never have more rows than it has cells, so a row span is
    // clamped to the cell count for the `active_rowspans` bookkeeping below: a
    // larger span carries into rows that can't exist and so has no additional
    // layout effect. The clamp also bounds the `active_rowspans` allocation, so
    // a hostile specifier such as `.1000000000+` can't trigger a
    // multi-gigabyte allocation. (The cell's reported [`rowspan`] keeps the
    // literal parsed value, matching Asciidoctor.)
    //
    // [`rowspan`]: TableCell::rowspan
    let max_rowspan = raw_cells.len().saturating_add(1);

    let mut raw_rows: Vec<Vec<RawCell<'src>>> = vec![];

    if ncols > 0 {
        // A queue: each completed row consumes the slots carried into it from
        // the front (`pop_front`), while a multi-row cell reserves
        // slots in the rows it extends into via the back. `VecDeque`
        // keeps both ends O(1); a `Vec` would pay an O(n) shift on
        // every `remove(0)`.
        let mut active_rowspans: VecDeque<usize> = VecDeque::from([0]);
        let mut column_visits = 0usize;
        let mut current_row: Vec<RawCell<'src>> = vec![];

        for raw in raw_cells {
            let colspan = raw.spec.colspan.clamp(1, max_colspan);
            let rowspan = raw.spec.rowspan.max(1).min(max_rowspan);

            // A cell that spans more than one row reserves `colspan` slots in
            // each of the rows it extends into (but not its own row).
            if rowspan > 1 {
                if active_rowspans.len() < rowspan {
                    active_rowspans.resize(rowspan, 0);
                }
                for slot in active_rowspans.iter_mut().take(rowspan).skip(1) {
                    *slot += colspan;
                }
            }

            column_visits += colspan;
            let cell_source = raw.content;
            current_row.push(raw);

            // The slots carried into the current row are `active_rowspans[0]`;
            // the deque is never empty here, so the fallback is
            // unreachable.
            let carried = active_rowspans.front().copied().unwrap_or(0);
            let effective = column_visits + carried;
            if effective >= ncols {
                if effective == ncols {
                    raw_rows.push(std::mem::take(&mut current_row));
                } else {
                    // Overrun: this cell's span pushes the row past `ncols`.
                    // Discard the whole row so the remaining cells stay aligned
                    // to the grid.
                    current_row.clear();
                    warnings.push(Warning::new(
                        cell_source,
                        WarningKind::TableCellExceedsColumnCount,
                    ));
                }
                column_visits = 0;
                active_rowspans.pop_front();
                if active_rowspans.is_empty() {
                    active_rowspans.push_back(0);
                }
            }
        }

        // If the table ends mid-row, the cells accumulated since the last
        // complete row never filled `ncols`. Matching Asciidoctor's
        // `close_table`, that incomplete row is dropped and an error is logged
        // against its last cell.
        if let Some(last) = current_row.last() {
            warnings.push(Warning::new(
                last.content,
                WarningKind::TableIncompleteRowAtEndOfTable,
            ));
        }
    }

    // Each cell is processed according to the style of the column it falls in.
    // A cell's column is its ordinal position within its row (matching
    // Asciidoctor, which assigns the column by cell count, not grid slot).
    // The header row (when present) is the first row and is always
    // processed as plain header content, regardless of the column styles,
    // so that a style operator doesn't affect the header row.
    let mut rows: Vec<TableRow<'src>> = Vec::with_capacity(raw_rows.len());
    let mut header_anchors: Vec<HeaderAnchor<'src>> = vec![];
    for (row_idx, raw_row) in raw_rows.into_iter().enumerate() {
        let is_header = has_header && row_idx == 0;
        let mut cells = Vec::with_capacity(raw_row.len());
        for (col_idx, raw) in raw_row.into_iter().enumerate() {
            let column = columns.get(col_idx).cloned().unwrap_or_default();
            cells.push(TableCell::parse(
                raw,
                &column,
                is_header,
                separator,
                &mut header_anchors,
                parser,
                warnings,
            ));
        }
        rows.push(TableRow { cells });
    }

    // Asciidoctor catalogs the anchor that leads a header cell only once it has
    // read the rest of the table (`Table#partition_header_footer`), so the
    // header cells were built cataloging nothing and are cataloged now, from
    // the leading anchors they kept. So where a header cell and the rest of the
    // table catalog the same ID, the rest of the table's is registered and the
    // header cell's is the duplicate.
    for (anchor, source) in &header_anchors {
        register_cataloged_anchors(anchor, parser, *source);
    }

    (columns, rows)
}

/// The anchor that leads a header cell's text, if any, with its reference text
/// resolved, and the cell's source, kept until the rest of the table has been
/// read so that the anchor can be cataloged then (see [`build_psv_table`]).
type HeaderAnchor<'src> = (Vec<ResolvedAnchor>, Span<'src>);

/// Build the columns and rows of a delimiter-separated table (CSV, TSV, or
/// DSV).
///
/// The body is split into a flat list of [fields](DataField) by the format's
/// parser, then flowed into fixed-width rows. The column count comes from the
/// `cols` attribute (`cols_attr`) or, when that is absent, from the number of
/// fields in the first row. Because a data cell carries no span, the fields are
/// simply chunked `ncols` at a time; any fields left over after the last
/// complete row are dropped ("extra cells at the end of the last row get
/// dropped"). The first row is the header when `has_header` is set.
fn build_data_table<'src>(
    body: TableBody<'src>,
    data_format: DataFormat,
    parser: &mut Parser,
    warnings: &mut Vec<Warning<'src>>,
) -> (Vec<TableColumn>, Vec<TableRow<'src>>) {
    let TableBody {
        inside,
        separator,
        cols_attr,
        autowidth,
        has_header,
    } = body;

    let separator = separator.as_str();

    // DSV is parsed by its own, simpler rules; CSV and TSV share their rules
    // and differ only in the default separator (resolved by the caller).
    // PSV never reaches this builder.
    let (fields, first_row_len) = if data_format == DataFormat::Dsv {
        parse_dsv_fields(&inside, separator)
    } else {
        parse_csv_fields(&inside, separator, warnings)
    };

    let ncols = if cols_attr.is_empty() {
        first_row_len
    } else {
        cols_attr.len()
    };

    let columns = finalize_columns(cols_attr, ncols, autowidth);

    // A row that the table ends in the middle of is dropped, as in
    // Asciidoctor's `close_table`, and is reported at its last cell.
    if fields.len().checked_rem(ncols).is_some_and(|rem| rem > 0)
        && let Some(last) = fields.last()
    {
        warnings.push(Warning::new(
            last.content,
            WarningKind::TableIncompleteRowAtEndOfTable,
        ));
    }

    // Integer division drops any partial trailing row; `checked_div` yields
    // zero rows when there are no columns.
    let nrows = fields.len().checked_div(ncols).unwrap_or(0);
    let mut rows: Vec<TableRow<'src>> = Vec::with_capacity(nrows);
    let mut fields = fields.into_iter();
    for row_idx in 0..nrows {
        let is_header = has_header && row_idx == 0;
        let mut cells = Vec::with_capacity(ncols);
        for col_idx in 0..ncols {
            // `nrows * ncols <= fields.len()`, so the iterator always yields.
            let Some(field) = fields.next() else { break };
            let column = columns.get(col_idx).cloned().unwrap_or_default();
            cells.push(TableCell::parse_data(
                field, &column, is_header, parser, warnings,
            ));
        }
        rows.push(TableRow { cells });
    }

    (columns, rows)
}

/// A single field of a delimiter-separated (CSV, TSV, or DSV) table, as located
/// by [`parse_csv_fields`] or [`parse_dsv_fields`].
///
/// `content` is the field's value span with surrounding whitespace already
/// stripped. `replacement` holds the value after quote or escape processing
/// when it differs from `content` (a CSV value with a doubled-quote escape, or
/// a DSV value with a backslash-escaped separator); it is `None` when the span
/// is the verbatim value.
struct DataField<'src> {
    content: Span<'src>,
    replacement: Option<String>,
}

/// Parse a CSV/TSV region into its [fields](DataField), returning them in
/// document order together with the number of fields in the first row.
///
/// The rules, loosely based on RFC 4180: empty lines are skipped; whitespace
/// surrounding each value is stripped; a value may be enclosed in double
/// quotes, within which the separator and newlines are literal and a double
/// quote is written by doubling it (`""`). A newline that is not inside a
/// quoted value ends the row. The fields are returned flat; the caller flows
/// them into rows.
///
/// This mirrors Asciidoctor's `Table::ParserContext`: a separator or newline is
/// a cell boundary only when the text accumulated since the previous boundary
/// has no [unclosed quote](has_unclosed_quotes); otherwise it is part of the
/// value. As a result a value whose opening quote is never properly closed (or
/// that has trailing characters after its closing quote) keeps its quotes and
/// absorbs the following separators, rather than being treated as enclosed.
fn parse_csv_fields<'src>(
    region: &TableText<'src>,
    separator: &str,
    warnings: &mut Vec<Warning<'src>>,
) -> (Vec<DataField<'src>>, usize) {
    let data = region.as_str();
    let n = data.len();
    let sep_len = separator.len().max(1);
    let at = |k: usize| data.as_bytes().get(k).copied();
    let starts_with_sep = |pos: usize| data.get(pos..).is_some_and(|s| s.starts_with(separator));

    let mut fields: Vec<DataField<'src>> = vec![];
    let mut first_row_len = 0usize;
    let mut first_row_done = false;
    let mut fields_in_row = 0usize;

    // The raw text of the cell currently being accumulated runs from
    // `cell_start` to the next boundary.
    let mut cell_start = 0usize;
    let mut i = 0usize;

    while i <= n {
        let at_eof = i == n;
        let at_sep = !at_eof && starts_with_sep(i);
        let at_nl = !at_eof && at(i) == Some(b'\n');

        if !(at_eof || at_sep || at_nl) {
            i += 1;
            continue;
        }

        let raw = data.get(cell_start..i).unwrap_or_default();

        // A separator or newline that falls inside an unclosed quoted value is
        // part of the value, not a boundary; absorb it and keep scanning.
        if !at_eof && has_unclosed_quotes(raw) {
            i += if at_sep { sep_len } else { 1 };
            continue;
        }

        // A wholly blank physical line (or trailing blank text at the end of
        // the region) between rows is skipped rather than emitted as an
        // empty cell. A blank cell that follows a separator on a
        // populated line is kept.
        let blank_skip = (at_nl || at_eof) && fields_in_row == 0 && raw.trim().is_empty();
        if !blank_skip {
            fields.push(make_csv_field(region, cell_start, i, warnings));
            fields_in_row += 1;
            if !first_row_done {
                first_row_len = fields_in_row;
            }
        }

        if at_eof {
            break;
        }

        if at_nl {
            // The newline ends the row. The first populated row fixes the
            // implicit column count.
            if fields_in_row > 0 {
                first_row_done = true;
            }
            fields_in_row = 0;
            cell_start = i + 1;
            i += 1;
        } else {
            cell_start = i + sep_len;
            i += sep_len;
        }
    }

    (fields, first_row_len)
}

/// Build a CSV/TSV [field](DataField) from the byte range `start..end`,
/// applying Asciidoctor's `close_cell` value processing.
///
/// The value is stripped of surrounding whitespace; then, if it is enclosed in
/// double quotes, the quotes are removed and the inner value is stripped again,
/// so the field's [content](DataField::content) span points at the actual value
/// (this matters for an AsciiDoc cell, which parses that span). Finally any run
/// of consecutive double quotes is collapsed to one (so an escaped `""` becomes
/// a single `"`). A value that is not enclosed (no leading quote, or trailing
/// characters after the closing quote) keeps its quotes and is only collapsed.
///
/// A lone double quote is an unclosed quoted value: it logs an error and the
/// cell is set to empty (matching Asciidoctor).
fn make_csv_field<'src>(
    region: &TableText<'src>,
    start: usize,
    end: usize,
    warnings: &mut Vec<Warning<'src>>,
) -> DataField<'src> {
    let trimmed = trim_range(region.as_str(), start..end);
    let data = region.text(trimmed.clone());

    let content = if data == "\"" {
        warnings.push(Warning::new(
            region.span(trimmed.clone()),
            WarningKind::TableCsvDataHasUnclosedQuote,
        ));
        trimmed.start..trimmed.start
    } else if data.len() >= 2 && data.starts_with('"') && data.ends_with('"') {
        trim_range(region.as_str(), trimmed.start + 1..trimmed.end - 1)
    } else {
        trimmed
    };

    let value = squeeze_quotes(region.text(content.clone()));
    let content = region.span(content);
    let replacement = (value != content.data()).then_some(value);

    DataField {
        content,
        replacement,
    }
}

/// Returns `range` (a range of `data`) without the whitespace that surrounds
/// its text, as [`str::trim`] decides.
fn trim_range(data: &str, range: Range<usize>) -> Range<usize> {
    let text = data.get(range.clone()).unwrap_or_default();
    let start = range.start + (text.len() - text.trim_start().len());
    start..start + text.trim().len()
}

/// Collapse every run of consecutive double quotes to a single double quote,
/// matching Ruby's `String#squeeze('"')`.
///
/// Note: the `continue` intentionally leaves `prev_quote` set, so a run of
/// *N ≥ 2* consecutive `"` collapses to a single `"` (e.g. `""""` -> `"`), not
/// to pairs. This deliberately matches Asciidoctor rather than strict RFC 4180,
/// under which only `""` is a double-quote escape — don't "fix" it to a
/// two-character collapse without also changing Asciidoctor.
fn squeeze_quotes(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut prev_quote = false;
    for c in text.chars() {
        if c == '"' {
            if prev_quote {
                continue;
            }
            prev_quote = true;
        } else {
            prev_quote = false;
        }
        out.push(c);
    }
    out
}

/// Determine whether `buffer` (the cell text accumulated so far) holds an
/// unclosed double quote, a direct port of Asciidoctor's
/// `Table::ParserContext#buffer_has_unclosed_quotes?`.
///
/// Only a value that begins with a double quote can be "quoted"; for any other
/// value embedded quotes are literal and this returns `false`. A leading quote
/// is unclosed until a matching trailing quote appears (accounting for escaped
/// `""` pairs).
///
/// Note: the escaped-pair collapse (`replace("\"\"", "")`) runs before the
/// start/end check, so `"""` collapses to a single `"` and is reported
/// *closed*. Strict RFC 4180 would read `"""` as an unclosed field (open quote
/// plus escaped `""` + missing close); this matches Asciidoctor's
/// `buffer_has_unclosed_quotes?` instead, so the divergence is intentional.
fn has_unclosed_quotes(buffer: &str) -> bool {
    let record = buffer.trim();

    if record == "\"" {
        return true;
    }

    if !record.starts_with('"') {
        return false;
    }

    let trailing_quote = record.ends_with('"');
    if (trailing_quote && record.ends_with("\"\"")) || record.starts_with("\"\"") {
        let collapsed = record.replace("\"\"", "");
        collapsed.starts_with('"') && !collapsed.ends_with('"')
    } else {
        !trailing_quote
    }
}

/// Parse a DSV region into its [fields](DataField), returning them in document
/// order together with the number of fields in the first row.
///
/// Each non-empty line is a row. Whitespace surrounding each value is stripped,
/// and the separator can be included in a value by escaping it with a single
/// backslash (`\:`). An enclosing character is not recognized.
///
/// An escaped separator at the very end of a line keeps its value open across
/// the line end, so the value (and its row) continue on the next line, as in
/// Asciidoctor. A blank next line closes the value instead.
fn parse_dsv_fields<'src>(
    region: &TableText<'src>,
    separator: &str,
) -> (Vec<DataField<'src>>, usize) {
    let data = region.as_str();
    let n = data.len();
    let sep_len = separator.len().max(1);
    let escaped = format!("\\{separator}");
    let at = |k: usize| data.as_bytes().get(k).copied();

    let mut fields: Vec<DataField<'src>> = vec![];
    let mut first_row_len = 0usize;
    let mut row_count = 0usize;
    let mut fields_in_row = 0usize;

    // The start of the field still open from the previous line, which ended
    // in an escaped separator.
    let mut open_field: Option<usize> = None;
    let mut i = 0usize;

    while i < n {
        let mut line_end = i;
        while line_end < n && at(line_end) != Some(b'\n') {
            line_end += 1;
        }
        let next_line = if line_end < n { line_end + 1 } else { line_end };

        let blank = data.get(i..line_end).unwrap_or("").trim().is_empty();
        if blank && open_field.is_none() {
            i = next_line;
            continue;
        }

        let mut field_start = open_field.take().unwrap_or(i);

        // The line's end, not counting a carriage return in front of the line
        // feed, which a reader would have removed.
        let content_end = if line_end > i && at(line_end - 1) == Some(b'\r') {
            line_end - 1
        } else {
            line_end
        };

        let in_line = |pos: usize| {
            data.get(pos..line_end)
                .is_some_and(|s| s.starts_with(separator))
        };

        let mut continues = false;
        let mut p = i;

        while p < content_end && !blank {
            // A backslash that escapes the separator (`\:`) is not a boundary;
            // skip past both so the separator stays in the value. One at the
            // very end of the line keeps the value open onto the next line.
            if at(p) == Some(b'\\')
                && data
                    .get(p + 1..line_end)
                    .is_some_and(|s| s.starts_with(separator))
            {
                p += 1 + sep_len;
                continues = p == content_end && next_line < n;
                continue;
            }

            continues = false;

            if in_line(p) {
                fields.push(make_dsv_field(region, field_start, p, &escaped, separator));
                fields_in_row += 1;
                p += sep_len;
                field_start = p;
                continue;
            }

            p += 1;
        }

        if continues {
            open_field = Some(field_start);
            i = next_line;
            continue;
        }

        // The final field of the line runs to the line end.
        fields.push(make_dsv_field(
            region,
            field_start,
            line_end,
            &escaped,
            separator,
        ));
        fields_in_row += 1;

        if row_count == 0 {
            first_row_len = fields_in_row;
        }
        row_count += 1;
        fields_in_row = 0;

        i = next_line;
    }

    (fields, first_row_len)
}

/// Build a DSV [field](DataField) from the byte range `start..end`, unescaping
/// any backslash-escaped separators (`escaped`, e.g. `\:`) into the bare
/// separator.
fn make_dsv_field<'src>(
    region: &TableText<'src>,
    start: usize,
    end: usize,
    escaped: &str,
    separator: &str,
) -> DataField<'src> {
    let trimmed = trim_range(region.as_str(), start..end);
    let (content, filtered) = region.content(trimmed);
    let text = filtered.as_deref().unwrap_or(content.data());
    let replacement = if text.contains(escaped) {
        Some(text.replace(escaped, separator))
    } else {
        filtered
    };

    DataField {
        content,
        replacement,
    }
}

/// Process a cell's content according to its [style](ColumnStyle), shared by
/// the PSV and data-format cell builders.
///
/// `trimmed` is the cell's content span with surrounding whitespace already
/// removed. `replacement` is the pre-filtered value (an escaped separator
/// unescaped, a line comment removed, or a CSV/DSV value after quote/escape
/// processing) when it differs from `trimmed`. The
/// [`AsciiDoc`](ColumnStyle::AsciiDoc) style parses the value as a nested
/// document (from an owned copy when there is a `replacement`). Every other
/// style produces inline [`Simple`](TableCellContent::Simple) content with only
/// the special-characters substitution for [`Literal`](ColumnStyle::Literal)
/// and the normal group otherwise.
///
/// `cataloged` says which inline anchors of inline content are cataloged:
/// [`Leading`](CatalogedAnchors::Leading) for a cell of the default PSV
/// format, [`Nothing`](CatalogedAnchors::Nothing) for a cell of a data format
/// or a header cell. A header cell passes `header_anchors`, where the anchor
/// that leads its source text is kept so that it can be cataloged once the
/// table has been read (see [`build_psv_table`]). The paragraphs of an AsciiDoc
/// cell's nested document catalog their own.
fn process_content<'src>(
    trimmed: Span<'src>,
    replacement: Option<String>,
    style: ColumnStyle,
    cataloged: CatalogedAnchors,
    header_anchors: Option<&mut Vec<HeaderAnchor<'src>>>,
    parser: &mut Parser,
    warnings: &mut Vec<Warning<'src>>,
) -> TableCellContent<'src> {
    if style == ColumnStyle::AsciiDoc {
        // The AsciiDoc style effectively creates a nested, standalone AsciiDoc
        // document in the cell. It inherits the parent document's attributes,
        // but any attribute it defines is scoped to the cell and must
        // not leak back into the parent. Snapshot the attribute set
        // before parsing and restore it afterward to enforce that
        // boundary (matching Asciidoctor, where a `:foo:` set inside a
        // cell is not visible after the table).
        let saved_attributes = parser.attribute_values.clone();
        let saved_attribute_contents = parser.attribute_contents.clone();

        // An attribute that is set in the parent document cannot be modified
        // inside the cell. Lock every inherited attribute that currently holds
        // a value for the duration of the cell (other than the handful
        // of exceptions the spec carves out), so a body assignment to
        // one of them is ignored. An attribute that is unset in the
        // parent is not locked: the cell may assign it (matching
        // Asciidoctor, which here diverges from the spec's "set or
        // explicitly unset" wording). The lock set is saved and
        // restored so it applies only within the cell and nests correctly.
        // An attribute set in the parent is locked, as is one hard set or unset
        // through the API (its modification context is `ApiOnly`) even though
        // it is unset — matching Asciidoctor, where an API-controlled
        // attribute can never be overridden in a cell. An attribute
        // merely unset in the parent document is not locked, so the
        // cell may assign it.
        //
        // The inherited attribute set is the shared built-in defaults with the
        // parent's per-parser entries (`saved_attributes`) layered on top, so
        // walk both, letting a per-parser entry shadow a like-named built-in.
        // The synthesized backend-family and `safe-mode-*` flags need no lock
        // here: they are read-only intrinsics that reject a cell-body
        // assignment on their own (see `DERIVED_FAMILY_FLAG` /
        // `SAFE_MODE_ACTIVE_FLAG`), which a static lock could not do
        // anyway once the cell changes its own doctype.
        let saved_locks = parser.locked_attribute_names.clone();

        // The cached section-numbering depth is frozen at the end of the
        // enclosing document's header, so it holds the parent's value
        // throughout the cell. A cell that assigns its own
        // `sectnumlevels` refreshes it (see
        // `Parser::set_attribute_from_body`); snapshot and restore it here so
        // that refresh cannot leak back into the parent's numbering.
        let saved_sectnumlevels = parser.sectnumlevels;
        {
            // Whether `name` (holding `value` in the inherited set) must be
            // locked for the cell. Kept separate from the insert so each source
            // can own its name only when it is actually locked: a built-in name
            // is `&'static` and stored borrowed (no allocation), while a
            // dynamic parent-defined name is cloned into an owned
            // entry.
            let should_lock = |name: &str, value: &AttributeValue| {
                let api_locked = value.modification_context == ModificationContext::ApiOnly;
                (!matches!(value.value, InterpretedValue::Unset) || api_locked)
                    && !ASCIIDOC_CELL_MODIFIABLE_ATTRIBUTES.contains(&name)
            };

            let locks = &mut parser.locked_attribute_names;
            for (name, value) in built_in_attrs_iter() {
                // A character replacement attribute (`sp`, `amp`, …) that the
                // parent does not define is not an attribute the cell
                // inherits, so the cell may define it.
                if !saved_attributes.contains_key(name)
                    && !is_character_replacement(name)
                    && should_lock(name, value)
                {
                    locks.insert(Cow::Borrowed(name.as_str()));
                }
            }

            for (name, value) in saved_attributes.iter() {
                if should_lock(name, value) {
                    locks.insert(Cow::Owned(name.clone()));
                }
            }
        }

        // The modifiable attributes may always be changed inside a cell, even
        // when the parent or the API set them with a restrictive modification
        // context. Materialize each into the per-parser map (a built-in such as
        // `toc` otherwise lives only in the shared table) with a relaxed
        // context for the duration of the cell so a body assignment is
        // honored; the snapshot restore reverts it afterward.
        let attrs = &mut parser.attribute_values;
        for name in ASCIIDOC_CELL_MODIFIABLE_ATTRIBUTES {
            if let Some(mut attr) = attrs.get(name).or_else(|| built_in_attr(name)).cloned() {
                attr.modification_context = ModificationContext::Anywhere;
                attrs.insert((*name).to_owned(), attr);
            }
        }

        // A cell does not inherit the parent's doctype; it resets to the
        // default (`article`). The cell body may still set its own
        // doctype, and the derived `backend-html5-doctype-*` attribute
        // is refreshed to match.
        parser.force_doctype("article");

        // Likewise, a cell does not inherit the parent's `toc` setting: a
        // nested document starts without a table of contents and may
        // enable its own. Reset the value to unset; the relax loop
        // above already made `toc` modifiable inside the cell, so a
        // cell-body `:toc:` is still honored.
        if let Some(toc) = parser.attribute_values.get_mut("toc") {
            toc.value = InterpretedValue::Unset;
        }

        // Nor does it inherit the `toc-position`. It does inherit the
        // `toc-placement`, but if that is unset in the parent, it starts out
        // with the default.
        parser.attribute_values.remove("toc-position");
        if let Some(placement) = parser.attribute_values.get_mut("toc-placement")
            && placement.value == InterpretedValue::Unset
        {
            placement.value = InterpretedValue::Value("auto".to_owned());
        }

        // Nor does a cell inherit the parent's title: it has one only if its
        // own header declares it. It does inherit the `title` attribute, which
        // is its title for a `doctitle` that its header leaves unset.
        parser.hide_document_title();
        let saved_title_attribute = parser.inherit_title_attribute();

        // A cell whose content holds a preprocessor directive (see
        // [`content_has_directive`]), or whose text differs from its source
        // span (an escaped separator was unescaped or a line comment was
        // removed), is parsed from an owned source the cell carries; every
        // other cell is parsed in place from the parent document's
        // source, which keeps its spans (and line numbers) and avoids a
        // copy.
        let text = replacement.as_deref().unwrap_or(trimmed.data());
        let cell = if replacement.is_some() || content_has_directive(text) {
            // `trimmed` indexes the document source unless this cell is itself
            // being parsed from some *other* cell's owned (include-expanded)
            // source: an owned source is a private copy whose spans index that
            // copy's own source map rather than the document's. A cell nested
            // inside a borrowed cell keeps document spans and so is still at
            // "document level" here.
            let at_document_level = !parser.is_in_owned_cell_source();

            // The cell content is a contiguous slice of the source it came from
            // (the document source at document level, or an enclosing owned
            // cell's expanded source otherwise), so it may itself have
            // originated from an `include::`d file. Look up the file and line
            // the cell's first line came from — through the document source map
            // at document level, or through the enclosing owned cell's source
            // map otherwise — so a directive that fails to resolve reports the
            // correct originating file (rather than "(root file)") and so its
            // warning carries the right cursor.
            let cell_origin = if at_document_level {
                parser
                    .source_map
                    .clone()
                    .and_then(|sm| sm.original_file_and_line(trimmed.line()))
            } else {
                parser.owned_cell_original_file_and_line(trimmed.line())
            };
            let cell_origin_file = cell_origin.as_ref().and_then(|sl| sl.file.clone());
            let cell_is_included = cell_origin.as_ref().is_some_and(|sl| sl.included);

            // Re-run the preprocessor over the cell content, naming the file it
            // came from so an unresolved directive is attributed to it. Keep
            // the resulting source map: while this cell's owned
            // source is parsed it lets a directive buried deeper
            // (e.g. in a nested table cell) map its position back
            // to the file and line it originally came from.
            let source_lines = cell_source_lines(trimmed);
            let (expanded, cell_source_map, preprocessor_warnings, cell_includes) =
                preprocess_cell_first_line(
                    text,
                    &source_lines,
                    parser,
                    cell_origin_file.as_deref(),
                    cell_is_included,
                );

            // An AsciiDoc table cell shares the enclosing document's catalog
            // (only its footnote list is cell-local), so a file included by the
            // cell registers on the document's include registry — as it does in
            // Asciidoctor, where the cell's nested document shares the parent's
            // `catalog[:includes]`. Note that xrefs are interpreted in document
            // order as blocks parse, so only xrefs in this cell and beyond
            // observe these entries; Asciidoctor, which resolves xrefs after
            // the whole document is read, has no such ordering.
            for (key, full) in &cell_includes {
                parser.register_include(key, *full);
            }

            // A warning that has no pre-resolved origin is located by its
            // offset into the expanded cell source, which stays with the cell.
            // Resolve it here through the cell's source map, so that a
            // directive in a file the cell included is reported there.
            let mut expanded_cursor = SpanCursor::new(Span::new(&expanded));
            let preprocessor_warnings: Vec<(WarningKind, Option<SourceLine>)> =
                preprocessor_warnings
                    .into_iter()
                    .map(|pw| {
                        let resolve =
                            |origin| absolute_cell_directive_origin(origin, cell_origin.as_ref());

                        let origin = if pw.origin.is_some() {
                            resolve(pw.origin)
                        } else if pw.len > 0 {
                            let line = expanded_cursor.slice(pw.offset..pw.offset + pw.len).line();

                            // The cell's own first line needs no origin:
                            // `directive_line`, below, is its location.
                            resolve(cell_source_map.original_file_and_line(line))
                                .filter(|origin| Some(origin) != cell_origin.as_ref())
                        } else {
                            // An included file without content has no line of
                            // its own to resolve.
                            None
                        };

                        (pw.warning, origin)
                    })
                    .collect();

            let cell_source_map = Arc::new(cell_source_map);

            // The cell's first line as it appears in the source it was sliced
            // from. Only that first line reaches this inner preprocessor (see
            // `preprocess_cell_first_line`), so every warning the preprocessor
            // just produced belongs to it.
            let directive_line = trimmed.take_line().item;

            // The preprocessor locates each warning (e.g. an unresolved include
            // target) by byte offset into the expanded cell source, which is
            // owned by the cell and cannot escape it.
            if at_document_level {
                // `directive_line` indexes the document source, so re-anchor
                // each warning to it: its cursor then maps back to the
                // directive's true (file, line) through the document source
                // map. A warning from a file the cell included carries that
                // location as its origin.
                for (warning, origin) in preprocessor_warnings {
                    warnings.push(Warning::with_origin(directive_line, warning, origin));
                }
            } else {
                // `directive_line` indexes an enclosing owned cell's private
                // source, which no document span maps to. Record each warning
                // against the directive's line in that owned source instead;
                // `record_owned_cell_warning` resolves it to the originating
                // (file, line), and a document-level cell up the stack surfaces
                // it with that pre-resolved origin (see below). A warning from
                // a file the cell included passes its own origin through as the
                // override.
                for (warning, origin) in preprocessor_warnings {
                    parser.record_owned_cell_warning(directive_line.line(), warning, origin);
                }
            }

            // Everything queued from here until the owned parse ends is located
            // relative to this cell's own source.
            let owned_warnings_mark = parser.owned_cell_warnings_len();

            let owned = OwnedCell::new(expanded, |source| {
                // Warnings from the owned parse borrow the owned source and so
                // cannot escape it. They are resolved through this cell's
                // source map below and queued with the other owned-cell
                // warnings, which a document-level cell surfaces.
                let mut owned_warnings: Vec<Warning<'_>> = vec![];

                // Substitution warnings (e.g. `attribute-missing=warn`)
                // recorded while parsing this owned source
                // carry offsets into it, not the
                // primary document source, so they too must be discarded.
                let substitution_warnings_mark = parser.substitution_warnings_len();

                // Publish this cell's source map for the duration of its parse,
                // so a directive buried in the owned source (e.g. in a nested
                // table cell) can map its position back to the originating
                // (file, line), and so a table nested within cannot mis-map its
                // spans against the document source map.
                parser.push_owned_cell_source_map(cell_source_map);
                let cell = parse_asciidoc_cell_body(Span::new(source), parser, &mut owned_warnings);

                // A warning from the cell's own block parse is located by its
                // line in the owned source. One that already carries a
                // pre-resolved origin (raised by a directive in a cell nested
                // within) keeps it.
                for w in owned_warnings {
                    parser.record_owned_cell_warning(w.location.line(), w.kind, w.origin);
                }

                let owned_root = Span::new(source);
                for sw in parser.drain_substitution_warnings_since(substitution_warnings_mark) {
                    let warning_source = owned_root.slice(sw.offset..sw.offset + sw.len);

                    // A substitution warning locates itself by offset into the
                    // owned source, so it has no pre-resolved origin; resolve
                    // it through this cell's source map
                    // (the directive-warning override path
                    // does not apply).
                    parser.record_owned_cell_warning(warning_source.line(), sw.warning, None);
                }
                parser.pop_owned_cell_source_map();

                cell
            });

            // Rebase what the owned parse queued onto the source this cell was
            // sliced from: the document at document level, or the enclosing
            // owned cell (which rebases it again in turn) otherwise.
            parser.rebase_owned_cell_warnings_since(owned_warnings_mark, |origin| {
                absolute_cell_directive_origin(Some(origin.clone()), cell_origin.as_ref())
                    .unwrap_or(origin)
            });

            // A directive buried in this cell's owned source (e.g. an
            // unresolvable include in a nested table cell) recorded its warning
            // with a pre-resolved origin while the owned source was parsed
            // above. At document level, surface those now: anchor each to this
            // cell's directive line (a real document span) so it still has a
            // cursor, and carry its true origin so consumers can report the
            // file and line the failing directive actually lives
            // at. Deeper owned cells leave them queued for the
            // document-level cell enclosing them.
            if at_document_level {
                for rw in parser.take_owned_cell_warnings() {
                    warnings.push(Warning::with_origin(
                        directive_line,
                        rw.warning,
                        Some(rw.origin),
                    ));
                }
            }

            AsciiDocCell {
                store: CellStore::Owned(Arc::new(owned)),
            }
        } else {
            let cell = parse_asciidoc_cell_body(trimmed, parser, warnings);
            AsciiDocCell {
                store: CellStore::Borrowed(Box::new(cell)),
            }
        };

        parser.locked_attribute_names = saved_locks;
        parser.attribute_values = saved_attributes;
        parser.leave_title_attribute(saved_title_attribute);
        parser.attribute_contents = saved_attribute_contents;
        parser.sectnumlevels = saved_sectnumlevels;
        TableCellContent::AsciiDoc(cell)
    } else {
        // Line endings are normalized to LF, as Asciidoctor's reader does for
        // every line it reads, so a cell read from a CRLF source carries no
        // carriage returns. (An AsciiDoc cell needs no such step: its content
        // is parsed as a nested document, whose reader normalizes them.)
        let text = replacement.as_deref().unwrap_or(trimmed.data());
        let mut content = Content::from_filtered(trimmed, normalize_line_endings(text));

        // A literal cell gets only the special-characters substitution
        // (Asciidoctor's `BASIC_SUBS`), not the verbatim group: callouts are
        // not recognized in a table cell. Without the macros substitution it
        // holds no anchor to catalog.
        let substitutions = if style == ColumnStyle::Literal {
            SubstitutionGroup::Custom(vec![SubstitutionStep::SpecialCharacters])
        } else {
            SubstitutionGroup::Normal
        };
        // A literal cell is not scanned for anchors at all: only a cell with
        // neither the `asciidoc` nor the `literal` style (`normal_psv`) makes
        // Asciidoctor's `Table::Cell#catalog_inline_anchor` call. In
        // `l|[[x,LBL]]cell`, `<<x>>` renders `[x]` in Asciidoctor 2.0.26.
        let cataloged = if style == ColumnStyle::Literal {
            CatalogedAnchors::Nothing
        } else {
            cataloged
        };

        // A header cell's leading anchor, with its reference text resolved
        // now, before the cell's own text or any cell below it is substituted
        // (and so before either advances a counter it reads), as Asciidoctor
        // resolves it as it reads the cell.
        let leading_anchor = header_anchors
            .as_ref()
            .filter(|_| style != ColumnStyle::Literal)
            .map(|_| {
                resolve_cataloged_anchors(
                    &leading_source_anchor(text).into_iter().collect::<Vec<_>>(),
                    parser,
                    content.original(),
                )
            })
            .unwrap_or_default();

        substitutions.apply_cataloging(&mut content, parser, None, cataloged);

        if let Some(header_anchors) = header_anchors
            && style != ColumnStyle::Literal
        {
            header_anchors.push((leading_anchor, content.original()));
        }

        TableCellContent::Simple(content)
    }
}

/// Parses the body of an AsciiDoc table cell — a nested, standalone AsciiDoc
/// document — returning its (shown) title, the ID assigned to that title,
/// whether its doctype is `inline`, its table-of-contents configuration, its
/// blocks, a snapshot of the cell's resolved attribute state, and the footnotes
/// defined within the cell, as a [`CellDocument`].
///
/// The cell's content begins with a document header, which is parsed as the
/// header of a top-level document is ([`Header::parse`]), as in Asciidoctor:
/// attribute entries, comments and the block metadata of the title may precede
/// a level-0 title line (`= Title`), and an author line, a revision line and
/// further entries may follow it. An attribute that a header entry assigns is
/// not reassigned by the author or revision line, and an entry is accepted or
/// ignored as one in the enclosing document's body is (see
/// `Parser::set_attribute_from_header`), so the cell cannot change what it
/// inherited. The entries are returned as the cell's leading blocks.
///
/// The render-time decisions (`inline`, and whether the title is shown) depend
/// on the cell's now-mutated attribute state, so they are resolved before the
/// caller restores the parent's attribute snapshot.
///
/// The attribute snapshot is likewise taken here, before that restore, so the
/// cell can be introspected as the nested document it is: it captures the
/// attributes the cell inherited from the parent (plus any the cell body set),
/// mirroring how a top-level [`Document`](crate::Document) retains its own
/// resolved attribute state.
fn parse_asciidoc_cell_body<'src>(
    content: Span<'src>,
    parser: &mut Parser,
    warnings: &mut Vec<Warning<'src>>,
) -> CellDocument<'src> {
    // A nested document keeps its own footnote registry: footnotes defined
    // inside this cell must not be shared with (or numbered into the list of)
    // the enclosing document. We swap in a fresh, empty footnote list for the
    // duration of the cell parse and restore the parent's afterward. The cell's
    // own footnotes are retained and returned so a renderer can emit the
    // cell-local `#footnotes` block. The `footnote-number` counter is a
    // document-wide attribute and is deliberately *not* reset, so footnote
    // numbering continues across the cell as Asciidoctor does.
    let saved_footnotes = parser.take_footnotes();

    // A block title carried over from a section heading (see
    // `SectionBlock::parse`) must not cross this nested-document boundary in
    // either direction: a title left pending by the cell — e.g. a trailing
    // titled empty section — must not leak out and be claimed by the enclosing
    // document's next block, and (defensively) any parent-pending title must
    // not be claimed by the cell's first block. Reset it to `None` for the cell
    // and restore the parent's value afterward, like the footnote registry.
    let saved_pending_block_title = parser.pending_block_title.take();

    // Mark that we are inside an AsciiDoc cell (a nested document) for the
    // duration of the parse, so a table found within defaults its cell
    // separator to `!` rather than `|` (matching Asciidoctor's
    // `Document#nested?`).
    parser.enter_nested_document();

    // The cell body parses from its own owned source (whether include-expanded
    // or a borrowed `a|` cell), whose offsets do not map to the document.
    // Mark that so a footnote defined inside records no (misleading)
    // document location; see `Parser::owned_subsource_depth`.
    parser.owned_subsource_depth += 1;

    // An AsciiDoc cell is a nested document, where a section heading is again
    // valid — it is not a delimited-block body. Clear `in_delimited_block` for
    // the cell parse (saved and restored) so a `== …` line inside the cell is
    // recognized as a section even when the table itself sits inside a
    // delimited block, whose flag the parser would otherwise still be
    // carrying.
    let previously_in_delimited_block = parser.in_delimited_block;
    parser.in_delimited_block = false;

    // Likewise, the cell's sections are not subsections of any special section
    // (such as a `preface`) that encloses the table, so they are numbered on
    // their own terms. Clear the enclosing special-section state for the cell
    // parse and restore it afterward.
    let previous_special_section_numbered = parser.enclosing_special_section_numbered.take();

    // A nested document numbers its sections independently of the enclosing
    // document: the cell's first `== …` is section 1 regardless of how many
    // sections precede the table, and a cell inside an appendix numbers its
    // sections as normal sections rather than continuing the appendix's
    // numbering. Start the cell with fresh numbering state and restore the
    // parent's afterward, so the cell's sections neither inherit from nor
    // advance the enclosing document's counters. The `appendix-number`
    // counter is a document attribute rather than part of this state, so it
    // is (like `footnote-number`) shared with the cell, as in Asciidoctor.
    let saved_last_section_number = std::mem::take(&mut parser.last_section_number);

    let saved_last_appendix_section_number = std::mem::replace(
        &mut parser.last_appendix_section_number,
        SectionNumber::new_appendix(),
    );

    let saved_topmost_section_type =
        std::mem::replace(&mut parser.topmost_section_type, SectionType::Normal);

    // A nested document numbers its book parts from `I` as well.
    let saved_last_part_number = std::mem::take(&mut parser.last_part_number);

    // The cell's top-level sections have the cell document as their parent,
    // not the section enclosing the table, so a `=== …` opening the cell is
    // numbered `1`, not `1.1`.
    let saved_section_number = std::mem::take(&mut parser.enclosing_section_number);

    // The enclosing document's choice to show its title does not apply to the
    // cell's title. This follows the preprocessing of the cell's first line,
    // for which Asciidoctor uses the enclosing document's attributes.
    parser.reset_title_visibility();

    let header = Header::parse(content, parser);
    let body = header.item.after;
    warnings.extend(header.warnings);
    let mut header = header.item.item;

    parser.derive_attributes_from_header();

    // As at the top level, the `title` attribute does not outlive the header.
    parser.remove_title_attribute();

    let is_book = parser.attribute_value("doctype").as_str() == Some("book");
    let mut maw = parse_blocks_until(body, |_, _| false, parser);

    parser.enclosing_special_section_numbered = previous_special_section_numbered;
    parser.last_section_number = saved_last_section_number;
    parser.last_appendix_section_number = saved_last_appendix_section_number;
    parser.topmost_section_type = saved_topmost_section_type;
    parser.last_part_number = saved_last_part_number;
    parser.enclosing_section_number = saved_section_number;
    parser.in_delimited_block = previously_in_delimited_block;
    parser.owned_subsource_depth -= 1;
    parser.nested_document_depth -= 1;
    warnings.append(&mut maw.warnings);

    parser.pending_block_title = saved_pending_block_title;

    // Take the cell's own footnotes (leaving the registry empty) before
    // restoring the parent's, so they can be returned for the cell to expose.
    let footnotes = parser.take_footnotes().entries;
    parser.restore_footnotes(saved_footnotes);

    let inline = matches!(
        &*parser.attribute_value("doctype"),
        InterpretedValue::Value(v) if v == "inline"
    );

    // Whether it is shown or not, a title makes the content above the first
    // section a preamble, as at the top level (see `Preamble::split_from`).
    let has_title = header.title().is_some();

    // An AsciiDoc table cell's inner document is embedded output (like
    // `convert_string_to_embedded`), so its doctitle is hidden unless the cell
    // itself enables `showtitle` (see `Parser::reset_title_visibility`).
    //
    // A shown title is kept as it was parsed, so that its cross-references
    // are resolved with the rest of the cell's content.
    let title = if parser.resolve_show_title(false) {
        header.take_title()
    } else {
        None
    };

    let id = header.id().map(str::to_owned);

    // The cell is its own standalone document, so its table-of-contents
    // configuration comes from the cell's own `toc` family of attributes (which
    // it does not inherit from the parent). Resolve it here, before the caller
    // restores the parent's attribute snapshot.
    let toc = TocConfig::from_parser(parser);

    // Snapshot the cell's resolved attribute state while the parser still holds
    // it (the caller restores the parent's snapshot immediately after this
    // returns). The snapshot shares the parser's attribute tables
    // structurally, so it is cheap. It lets a caller introspect the nested cell
    // document — including the attributes it inherited from the parent — the
    // same way the top-level `Document` exposes its own.
    let attributes = parser.snapshot_attributes();

    // The cell exposes no header of its own, so its header's attribute
    // entries lead its blocks, in the form an entry in the body has.
    let mut blocks: Vec<Block<'src>> = header
        .into_attributes()
        .into_iter()
        .map(Block::DocumentAttribute)
        .collect();

    blocks.extend(Preamble::split_from(
        maw.item.item,
        body,
        has_title,
        is_book,
    ));

    CellDocument {
        title,
        id,
        inline,
        toc,
        blocks,
        attributes,
        footnotes,
    }
}

/// Returns `true` when the first line of an AsciiDoc cell's content holds a
/// preprocessor directive (`include::`, `ifdef::`, `ifndef::`, `ifeval::`, or
/// `endif::`, escaped with a backslash or not), which must be processed before
/// the cell is parsed (see [`preprocess_cell_first_line`]).
fn content_has_directive(content: &str) -> bool {
    let first_line = content.split('\n').next().unwrap_or_default();
    let first_line = first_line.strip_prefix('\\').unwrap_or(first_line);
    ["include::", "ifdef::", "ifndef::", "ifeval::", "endif::"]
        .iter()
        .any(|directive| first_line.starts_with(directive))
}

/// Runs the preprocessor over the first line of an AsciiDoc cell's content
/// and returns the cell's source: the processed first line followed by the
/// remaining lines as they are, with a source map that covers both.
///
/// The first line of a cell follows the cell's separator, so the enclosing
/// document's preprocessor did not see it as a directive. Asciidoctor runs that
/// line, and only that line, through a preprocessor of its own when the cell is
/// created (`Table::Cell#initialize`), which also removes the backslash from an
/// escaped directive. Every later line starts a line of the enclosing document
/// and was processed there already, so a directive left on one (because it was
/// escaped) is text. A conditional on the first line is therefore limited to
/// that line: a multiline `ifdef` that opens there guards nothing.
///
/// `source_lines` holds, for each line of `content`, the line of the cell's
/// source it came from (the cell's first line being line 1). Lines run on
/// without a gap unless a line comment was removed from the cell, which
/// leaves a gap where it was, so later lines are mapped to the lines they were
/// written on.
fn preprocess_cell_first_line(
    content: &str,
    source_lines: &[usize],
    parser: &Parser,
    file_name: Option<&str>,
    included: bool,
) -> (String, SourceMap, Vec<DeferredWarning>, Vec<(String, bool)>) {
    let (first_line, rest) = match content.split_once('\n') {
        Some((first_line, rest)) => (first_line, Some(rest)),
        None => (content, None),
    };

    let (mut expanded, mut source_map, warnings, includes) =
        preprocess_with_initial_file_name(first_line, parser, file_name, included);

    if let Some(rest) = rest {
        if !expanded.is_empty() && !expanded.ends_with('\n') {
            expanded.push('\n');
        }

        // The remaining lines start at the cell's second line. A new segment
        // starts wherever a removed line comment left a gap in the lines.
        let next_output_line = expanded.matches('\n').count() + 1;
        let mut previous: Option<usize> = None;
        for (index, line) in (2..=text_lines(rest).count() + 1).enumerate() {
            let source_line = source_lines.get(line - 1).copied().unwrap_or(line);
            if previous.is_none_or(|previous| source_line != previous + 1) {
                source_map.append(
                    next_output_line + index,
                    file_name,
                    included,
                    source_line,
                    Fidelity::Verbatim,
                );
            }
            previous = Some(source_line);
        }
        expanded.push_str(rest);
    }

    (expanded, source_map, warnings, includes)
}

/// A row of cells in a [`TableBlock`].
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct TableRow<'src> {
    cells: Vec<TableCell<'src>>,
}

impl<'src> TableRow<'src> {
    /// Returns the cells in this row.
    pub fn cells(&self) -> &[TableCell<'src>] {
        &self.cells
    }
}

/// A single cell in a [`TableBlock`].
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct TableCell<'src> {
    h_align: HorizontalAlignment,
    v_align: VerticalAlignment,
    style: ColumnStyle,
    colspan: usize,
    rowspan: usize,
    content: TableCellContent<'src>,
    source: Span<'src>,
}

impl<'src> TableCell<'src> {
    /// Build a cell from the raw (untrimmed) span of its content, processing it
    /// according to the [style](ColumnStyle) of the `column` the cell belongs
    /// to.
    ///
    /// The cell's horizontal and vertical alignment come from the alignment
    /// operators on its [specifier](RawCell::spec) when present; otherwise they
    /// are inherited from the column. Likewise, a style operator on the cell's
    /// specifier overrides the column's [style](ColumnStyle); with no cell
    /// style operator, the cell is processed with the column's style. A
    /// header cell (`is_header`) is always processed as plain header
    /// content, regardless of any style operator on the column or the cell.
    /// Alignment, however, is inherited from the column just as for a body
    /// cell: with no operator on its own specifier, a header cell falls back to
    /// the column's alignment. Only the column *style* is ignored for a header
    /// row, not its alignment.
    ///
    /// Leading and trailing whitespace is always stripped, and escaped cell
    /// separators (the table's `separator` character preceded by a backslash,
    /// e.g. `\|`) are unescaped. For every style but
    /// [`AsciiDoc`](ColumnStyle::AsciiDoc) the cell holds inline
    /// [`Content`](TableCellContent::Simple) to which substitutions are applied
    /// — only special characters for [`Literal`](ColumnStyle::Literal), the
    /// normal group otherwise. An [`AsciiDoc`](ColumnStyle::AsciiDoc) cell
    /// instead parses its content as a nested sequence of
    /// [blocks](TableCellContent::AsciiDoc).
    fn parse(
        raw: RawCell<'src>,
        column: &TableColumn,
        is_header: bool,
        separator: &str,
        header_anchors: &mut Vec<HeaderAnchor<'src>>,
        parser: &mut Parser,
        warnings: &mut Vec<Warning<'src>>,
    ) -> Self {
        // A cell's own alignment operator overrides the column's alignment;
        // with no operator, the cell inherits the column's alignment.
        // This applies to header and body cells alike: only the column
        // *style* is ignored for a header row (see below), not the
        // column alignment.
        let (h_align, v_align) = (
            raw.spec.h_align.unwrap_or(column.h_align),
            raw.spec.v_align.unwrap_or(column.v_align),
        );

        // A cell's own style operator overrides the column's style; with no
        // operator, the cell is processed with the column's style. The header
        // row is always processed as plain header content, so neither a column
        // nor a cell style operator ever affects a header cell.
        let style = if is_header {
            ColumnStyle::Default
        } else {
            raw.spec.style.unwrap_or(column.style)
        };

        let mut trimmed = trim_cell_content(raw.content, style);

        // A line comment removed from the start of the cell leaves the text
        // starting on a later line than the span, so start the span there too.
        if let Some(filtered) = &raw.filtered {
            let start = source_offset(raw.content.data(), trim_cell_range(filtered, style).start);
            if let Some(skipped) =
                start.checked_sub(trimmed.byte_offset() - raw.content.byte_offset())
                && skipped > 0
            {
                // An empty cell has less text than was skipped: its span
                // was trimmed to the comment line, whose removal leaves
                // nothing but the whitespace around it.
                trimmed = trimmed.slice_from(skipped.min(trimmed.data().len())..);
            }
        }

        // An escaped cell separator (a backslash in front of the table's
        // separator, e.g. `\|` or `\!`) is unescaped to the bare separator,
        // whatever the cell's style: Asciidoctor removes the backslash while
        // it splits the row into cells, so even the nested document of an
        // AsciiDoc cell never sees it. Only the active separator is unescaped,
        // so a `\|` in a `!`-separated table is left untouched. The text is
        // also the place where any line comment removed from inside the cell
        // is missing (see [`TableText`]).
        let escaped = format!("\\{separator}");
        let text = raw.filtered.as_deref().unwrap_or(raw.content.data());
        let replacement = if raw.filtered.is_some() || text.contains(&escaped) {
            let text = text.replace(&escaped, separator);
            let range = trim_cell_range(&text, style);
            Some(text.get(range).unwrap_or_default().to_owned())
        } else {
            None
        };

        // Asciidoctor catalogs only the anchor that leads a PSV cell's text. A
        // header cell keeps that anchor in `header_anchors` instead, to be
        // cataloged once the table has been read (see `build_psv_table`).
        let (cataloged, header_anchors) = if is_header {
            (CatalogedAnchors::Nothing, Some(header_anchors))
        } else {
            (CatalogedAnchors::Leading, None)
        };

        let content = process_content(
            trimmed,
            replacement,
            style,
            cataloged,
            header_anchors,
            parser,
            warnings,
        );

        Self {
            h_align,
            v_align,
            style,
            colspan: raw.spec.colspan.max(1),
            rowspan: raw.spec.rowspan.max(1),
            content,

            // The cell's source begins at its content, immediately after the
            // separator (before any trimming), so the cell's reported line is
            // the separator's line.
            source: raw.content,
        }
    }

    /// Build a cell from a [data field](DataField) of a delimiter-separated
    /// table (CSV, TSV, or DSV).
    ///
    /// Unlike a PSV cell, a data cell carries no per-cell specifier: its
    /// alignment and [style](ColumnStyle) come entirely from the `column`, and
    /// it always spans a single row and column. The separator escaping is
    /// handled by the format parser before this point, so the field already
    /// holds the extracted value (its [`replacement`](DataField::replacement),
    /// when present, is the value after quote/escape processing). A header cell
    /// (`is_header`) is processed as plain header content.
    fn parse_data(
        field: DataField<'src>,
        column: &TableColumn,
        is_header: bool,
        parser: &mut Parser,
        warnings: &mut Vec<Warning<'src>>,
    ) -> Self {
        let style = if is_header {
            ColumnStyle::Default
        } else {
            column.style
        };

        // A data field carries no cell specifier, so its alignment comes from
        // the column. This applies to header and body cells alike: only
        // the column style is ignored for a header row, not the column
        // alignment.
        let (h_align, v_align) = (column.h_align, column.v_align);

        // Asciidoctor catalogs no inline anchor in a data cell, not even one
        // that leads it: only a PSV cell is looked at for one.
        let source = field.content;
        let content = process_content(
            field.content,
            field.replacement,
            style,
            CatalogedAnchors::Nothing,
            None,
            parser,
            warnings,
        );

        Self {
            h_align,
            v_align,
            style,
            colspan: 1,
            rowspan: 1,
            content,
            source,
        }
    }

    /// Returns the horizontal alignment of this cell's content.
    ///
    /// The alignment comes from a horizontal alignment operator (`<`, `>`, or
    /// `^`) on the cell's specifier, which overrides the column's alignment. A
    /// cell with no horizontal alignment operator inherits its column's
    /// [`h_align`](TableColumn::h_align).
    pub fn h_align(&self) -> HorizontalAlignment {
        self.h_align
    }

    /// Returns the vertical alignment of this cell's content.
    ///
    /// The alignment comes from a vertical alignment operator (`.<`, `.>`, or
    /// `.^`) on the cell's specifier, which overrides the column's alignment. A
    /// cell with no vertical alignment operator inherits its column's
    /// [`v_align`](TableColumn::v_align).
    pub fn v_align(&self) -> VerticalAlignment {
        self.v_align
    }

    /// Returns the [style](ColumnStyle) applied to this cell's content.
    ///
    /// The style comes from a style operator in the last position of the cell's
    /// specifier (`a`, `d`, `e`, `h`, `l`, `m`, or `s`), which overrides the
    /// column's style. A cell with no style operator inherits its column's
    /// [`style`](TableColumn::style). A header cell is always
    /// [`Default`](ColumnStyle::Default), because the header row ignores style
    /// operators on both column and cell specifiers.
    pub fn style(&self) -> ColumnStyle {
        self.style
    }

    /// Returns the number of columns this cell spans.
    ///
    /// The span comes from a column span factor (`<n>`) or block span factor
    /// (`<n>.<n>`) in front of the span operator (`+`) on the cell's specifier.
    /// A cell with no column span factor spans a single column, so the default
    /// is `1`.
    pub fn colspan(&self) -> usize {
        self.colspan
    }

    /// Returns the number of rows this cell spans.
    ///
    /// The span comes from a row span factor (`.<n>`) or block span factor
    /// (`<n>.<n>`) in front of the span operator (`+`) on the cell's specifier.
    /// A cell with no row span factor spans a single row, so the default is
    /// `1`.
    pub fn rowspan(&self) -> usize {
        self.rowspan
    }

    /// Returns the interpreted content of this cell.
    pub fn content(&self) -> &TableCellContent<'src> {
        &self.content
    }

    /// Resolves any deferred cross-references in this cell's content.
    fn resolve_references(
        &mut self,
        titles: &ResolvedTitles,
        resolver: &dyn ReferenceResolver,
        renderer: &dyn InlineRenderer,
        warnings: &mut ReferenceWarnings<'src>,
    ) {
        let source = self.source;

        match &mut self.content {
            TableCellContent::Simple(content) => {
                content.resolve_references(resolver, renderer, warnings);
            }
            TableCellContent::AsciiDoc(cell) => {
                cell.resolve_references(titles, resolver, renderer, warnings, source);
            }
        }
    }
}

impl<'src> HasSpan<'src> for TableCell<'src> {
    /// Returns the cell's source span, which begins at the cell's content
    /// immediately after its separator. Its [line](Span::line) is therefore the
    /// line on which the cell starts.
    fn span(&self) -> Span<'src> {
        self.source
    }
}

/// The interpreted content of a [`TableCell`].
///
/// The variant is determined by the [style](ColumnStyle) of the cell's column:
/// an [`AsciiDoc`](ColumnStyle::AsciiDoc) column produces
/// [`AsciiDoc`](Self::AsciiDoc) content, and every other style produces
/// [`Simple`](Self::Simple) inline content.
///
/// This enum is `non_exhaustive`: further cell content kinds may be recognized
/// as the parser grows, so a host matching on it needs a catch-all arm.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
#[non_exhaustive]
pub enum TableCellContent<'src> {
    /// Inline content: the cell's text after its substitutions (normal for most
    /// styles, only special characters for [`Literal`](ColumnStyle::Literal))
    /// have been applied.
    Simple(Content<'src>),

    /// Block content: the cell's text parsed as a nested, standalone AsciiDoc
    /// document. Produced by the [`AsciiDoc`](ColumnStyle::AsciiDoc) style.
    AsciiDoc(AsciiDocCell<'src>),
}

/// The content of an [`AsciiDoc`](TableCellContent::AsciiDoc) table cell: a
/// nested, standalone AsciiDoc document.
///
/// Because the cell behaves like its own document, a few render-time decisions
/// depend on attribute state that is scoped to the cell and gone by the time
/// the document is rendered. They are therefore resolved while the cell is
/// parsed and captured here: whether the cell's nested document title is shown
/// (and its rendered text), and whether the cell's `doctype` is `inline` (in
/// which case a lone paragraph renders without the usual block wrapper).
///
/// The cell's parsed content is reached only through the accessor methods
/// below; how it is stored is an implementation detail.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct AsciiDocCell<'src> {
    store: CellStore<'src>,
}

/// How an [`AsciiDocCell`]'s parsed content is stored.
///
/// A cell whose content has no preprocessor directives is parsed in place from
/// the parent document's source ([`Borrowed`](Self::Borrowed)). A cell that
/// expands an `include::` directive owns its preprocessed source
/// ([`Owned`](Self::Owned)); the owned store is shared behind an [`Arc`] so the
/// cell stays cheaply cloneable.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
enum CellStore<'src> {
    /// Parsed in place from the parent document's source.
    ///
    /// Boxed to keep the two variants' sizes close (the [`Owned`](Self::Owned)
    /// variant is a single [`Arc`]).
    Borrowed(Box<CellDocument<'src>>),

    /// Parsed from an owned, include-expanded source the cell carries.
    Owned(Arc<OwnedCell>),
}

impl<'src> AsciiDocCell<'src> {
    /// Returns the cell's nested-document title, rendered to its display text.
    ///
    /// This is `Some` only when the cell's header has a level-0 title line
    /// (`= Title`) *and* the cell's effective `showtitle`/`notitle` state means
    /// that title is shown; otherwise it is `None`.
    pub fn title(&self) -> Option<&str> {
        match &self.store {
            CellStore::Borrowed(cell) => cell.title.as_ref().map(Content::rendered_str),
            CellStore::Owned(cell) => cell
                .borrow_dependent()
                .title
                .as_ref()
                .map(Content::rendered_str),
        }
    }

    /// Returns the cell's nested-document title as a [`Content`], when
    /// [`title`](Self::title) returns it.
    pub(crate) fn title_content(&self) -> Option<&Content<'_>> {
        match &self.store {
            CellStore::Borrowed(cell) => cell.title.as_ref(),
            CellStore::Owned(cell) => cell.borrow_dependent().title.as_ref(),
        }
    }

    /// Returns the ID assigned to the cell's nested-document title by a block
    /// anchor (`[[id]]`) or an attribute list (`[#id]`) above the title line,
    /// if any.
    ///
    /// Unlike [`title`](Self::title), this does not depend on whether the
    /// title is shown.
    pub fn id(&self) -> Option<&str> {
        match &self.store {
            CellStore::Borrowed(cell) => cell.id.as_deref(),
            CellStore::Owned(cell) => cell.borrow_dependent().id.as_deref(),
        }
    }

    /// Returns `true` when the cell's `doctype` resolves to `inline`.
    ///
    /// An `inline` document renders a lone paragraph as bare inline content,
    /// without the enclosing block wrapper.
    pub fn is_inline(&self) -> bool {
        match &self.store {
            CellStore::Borrowed(cell) => cell.inline,
            CellStore::Owned(cell) => cell.borrow_dependent().inline,
        }
    }

    /// Returns where (and whether) the cell's table of contents is generated.
    ///
    /// The cell is a standalone nested document, so this is resolved from the
    /// cell's own `toc` attribute and is independent of the parent document's
    /// setting.
    pub fn toc_mode(&self) -> TocMode {
        self.toc().mode
    }

    /// Returns the depth of section levels included in the cell's table of
    /// contents, resolved from the cell's own `toclevels` attribute (default
    /// `2`).
    pub fn toc_levels(&self) -> usize {
        self.toc().levels
    }

    /// Returns the title of the cell's table of contents, resolved from the
    /// cell's own `toc-title` attribute (default _Table of Contents_).
    pub fn toc_title(&self) -> &str {
        &self.toc().title
    }

    /// Returns the CSS class applied to the cell's table-of-contents container,
    /// resolved from the cell's own `toc-class` attribute (default `toc`).
    pub fn toc_class(&self) -> &str {
        &self.toc().class
    }

    /// Returns the resolved table-of-contents configuration for the cell.
    pub(crate) fn toc(&self) -> &TocConfig {
        match &self.store {
            CellStore::Borrowed(cell) => &cell.toc,
            CellStore::Owned(cell) => &cell.borrow_dependent().toc,
        }
    }

    /// Returns the blocks parsed from the cell's content.
    pub fn blocks(&self) -> &[Block<'_>] {
        match &self.store {
            CellStore::Borrowed(cell) => &cell.blocks,
            CellStore::Owned(cell) => &cell.borrow_dependent().blocks,
        }
    }

    /// Returns the footnotes defined within the cell, in document order.
    ///
    /// An AsciiDoc (`a`) cell is a nested, standalone document that keeps its
    /// own footnote registry, isolated from the enclosing document. These are
    /// the footnotes the cell defined, letting a renderer emit the cell-local
    /// `#footnotes` block the way Asciidoctor renders the cell's nested
    /// document. It mirrors
    /// [`Catalog::footnotes`](crate::document::Catalog::footnotes), which
    /// exposes the top-level document's own footnotes.
    pub fn footnotes(&self) -> &[FootnoteEntry] {
        match &self.store {
            CellStore::Borrowed(cell) => &cell.footnotes,
            CellStore::Owned(cell) => &cell.borrow_dependent().footnotes,
        }
    }

    /// Returns `true` because an AsciiDoc table cell is always a nested,
    /// standalone document.
    ///
    /// This mirrors Asciidoctor's `Document#nested?`, which is `true` for the
    /// document parsed from an AsciiDoc (`a`) cell and `false` for a top-level
    /// document. It is provided so a caller that has navigated to the cell can
    /// confirm it is introspecting a nested document (see also
    /// [`attribute_value`](Self::attribute_value) and its siblings, which
    /// expose the attributes the cell inherited from its parent).
    pub fn is_nested(&self) -> bool {
        true
    }

    /// Returns the resolved interpreted value of the named document attribute
    /// as the cell's nested document saw it.
    ///
    /// The cell inherits the parent document's attributes, so this reports an
    /// inherited value (such as a directory option the parent was configured
    /// with) as well as any attribute the cell body set for itself. It mirrors
    /// [`Document::attribute_value`](crate::Document::attribute_value) exactly,
    /// resolving the cell's introspectable attribute state the same way the
    /// top-level document resolves its own.
    pub fn attribute_value(&self, name: &str) -> Cow<'_, InterpretedValue> {
        self.attributes().attribute_value(name)
    }

    /// Returns `true` if the cell's nested document has a document attribute by
    /// this name (whether or not it is set).
    ///
    /// Mirrors [`Document::has_attribute`](crate::Document::has_attribute).
    pub fn has_attribute(&self, name: &str) -> bool {
        self.attributes().has_attribute(name)
    }

    /// Returns `true` if the cell's nested document has a document attribute by
    /// this name and it is set (i.e. not unset).
    ///
    /// Mirrors [`Document::is_attribute_set`](crate::Document::is_attribute_set).
    pub fn is_attribute_set(&self, name: &str) -> bool {
        self.attributes().is_attribute_set(name)
    }

    /// Returns the snapshot of the cell's resolved attribute state.
    fn attributes(&self) -> &ResolvedAttributes {
        match &self.store {
            CellStore::Borrowed(cell) => &cell.attributes,
            CellStore::Owned(cell) => &cell.borrow_dependent().attributes,
        }
    }

    /// Resolves any deferred cross-references in the cell's shown title, its
    /// blocks and its footnotes. `source` is the enclosing cell's span, used to
    /// anchor warnings raised from an [owned](CellStore::Owned) cell's private
    /// source.
    fn resolve_references(
        &mut self,
        titles: &ResolvedTitles,
        resolver: &dyn ReferenceResolver,
        renderer: &dyn InlineRenderer,
        warnings: &mut ReferenceWarnings<'src>,
        source: Span<'src>,
    ) {
        match &mut self.store {
            CellStore::Borrowed(cell) => {
                // This branch resolves into the *enclosing* accumulator, so the
                // document's own folded footnote renderings are set aside first
                // and restored afterwards. A cell keeps a footnote list of its
                // own and footnote indices restart per list, so a cell's
                // footnote `1` must never be installed onto the document's
                // footnote `1` — see `ReferenceWarnings::footnote_texts`.
                let enclosing = warnings.take_footnote_texts();

                if let Some(title) = &mut cell.title {
                    title.resolve_references(resolver, renderer, warnings);
                }

                for block in &mut cell.blocks {
                    block.resolve_references(titles, resolver, renderer, warnings);
                }

                let mut folded = crate::document::folds_by_index(warnings.take_footnote_texts());

                // A cell footnote records no document location (it is defined
                // in an owned sub-source), so resolution falls
                // back to `source`, the cell's span, for any
                // unresolved-reference warning.
                for footnote in &mut cell.footnotes {
                    let mine = folded.remove(&footnote.index);
                    footnote.resolve_references(resolver, renderer, warnings, source, mine);
                }

                warnings.footnote_texts = enclosing;
            }

            // The owned store is shared behind an `Arc`, but references are
            // resolved immediately after parsing while the cell is still its
            // sole owner, so `get_mut` succeeds.
            CellStore::Owned(cell) => {
                if let Some(cell) = Arc::get_mut(cell) {
                    cell.with_dependent_mut(|owned_source, dependent| {
                        // These blocks (and footnotes) borrow the cell's own
                        // owned source, so their warnings are collected
                        // separately and then re-anchored to the cell's span in
                        // the document.
                        let mut owned_warnings = ReferenceWarnings::default();

                        if let Some(title) = &mut dependent.title {
                            title.resolve_references(resolver, renderer, &mut owned_warnings);
                        }

                        for block in &mut dependent.blocks {
                            block.resolve_references(
                                titles,
                                resolver,
                                renderer,
                                &mut owned_warnings,
                            );
                        }

                        // A cell footnote records no document location, so its
                        // resolution falls back to the owned source span for
                        // any warning; those warnings
                        // are re-homed to the cell's span
                        // in the document below regardless.
                        let owned_root = Span::new(owned_source);

                        // Consumed here and carried no further: this cell's
                        // blocks registered their footnotes on the cell's own
                        // list, not the document's, and `rehome_into` leaves
                        // these behind for exactly that reason.
                        let mut folded =
                            crate::document::folds_by_index(owned_warnings.take_footnote_texts());

                        for footnote in &mut dependent.footnotes {
                            let mine = folded.remove(&footnote.index);
                            footnote.resolve_references(
                                resolver,
                                renderer,
                                &mut owned_warnings,
                                owned_root,
                                mine,
                            );
                        }

                        owned_warnings.rehome_into(warnings, source);
                    });
                }
            }
        }
    }
}

/// The parsed nested document of an [`AsciiDoc`](TableCellContent::AsciiDoc)
/// cell. It borrows from the source the cell was parsed from: the parent
/// document's for a cell parsed in place, or the cell's own (see
/// [`OwnedCell`]).
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
struct CellDocument<'src> {
    /// The title of the cell's nested document, when it is shown.
    title: Option<Content<'src>>,
    id: Option<String>,
    inline: bool,
    toc: TocConfig,
    blocks: Vec<Block<'src>>,
    attributes: ResolvedAttributes,
    footnotes: Vec<FootnoteEntry>,
}

self_cell! {
    /// An [`AsciiDoc`](TableCellContent::AsciiDoc) cell that owns its
    /// (include-expanded) source, with the parsed blocks borrowing from it.
    struct OwnedCell {
        owner: String,

        #[covariant]
        dependent: CellDocument,
    }

    impl {Debug, Eq, Hash, PartialEq}
}

/// Parse the value of the `cols` attribute into a list of columns, mirroring
/// Asciidoctor's `parse_colspecs`.
///
/// All spaces are first removed from the value. A wholly blank value yields no
/// columns (the caller then takes the column count from the first row), and a
/// lone integer (the deprecated `cols="3"` form) yields that many default
/// columns. Otherwise the value is a list of column specifiers separated by
/// commas, or by semicolons when no comma is present. An empty record (e.g. the
/// trailing field of `cols="1,,1"`) contributes a default column, a record
/// that is not a valid [column specifier](parse_col_spec) contributes nothing,
/// and a specifier may be preceded by a multiplier (`<n>*`) that repeats the
/// column `n` times (so `0*` contributes nothing either). When no record
/// contributes a column, the caller again takes the column count from the first
/// row.
///
/// The total column count is clamped to [`MAX_COLUMNS`]; the returned flag is
/// `true` when the value asked for more columns than that.
fn parse_cols(value: &str) -> (Vec<TableColumn>, bool) {
    // Asciidoctor strips every space from the cols value before parsing, so
    // `cols=" 1, 1 "` is equivalent to `cols="1,1"`.
    let records: String = value.chars().filter(|c| !c.is_whitespace()).collect();

    // A wholly blank cols value is ignored: the caller falls back to the column
    // count of the first row.
    if records.is_empty() {
        return (vec![], false);
    }

    // Deprecated single-integer form: `cols=3` is equivalent to `cols="3*"` and
    // produces that many equally sized columns. Only the canonical spelling of
    // an integer counts (Asciidoctor's `records == records.to_i.to_s`), so
    // `cols="02"` is a single column of width 2.
    if let Ok(count) = records.parse::<usize>()
        && count.to_string() == records
    {
        return (
            vec![TableColumn::default(); count.min(MAX_COLUMNS)],
            count > MAX_COLUMNS,
        );
    }

    // Split on commas when present, otherwise on semicolons (Asciidoctor
    // accepts either as the column-spec separator, but not a mix). Empty
    // records are kept: each one contributes a default column.
    let parts: Vec<&str> = if records.contains(',') {
        records.split(',').collect()
    } else {
        records.split(';').collect()
    };

    let mut columns: Vec<TableColumn> = vec![];
    let mut requested = 0usize;
    for part in parts {
        let (repeat, column) = if part.is_empty() {
            (1, TableColumn::default())
        } else if let Some(spec) = parse_col_spec(part) {
            spec
        } else {
            continue;
        };

        requested = requested.saturating_add(repeat);
        let room = MAX_COLUMNS.saturating_sub(columns.len());
        columns.extend(std::iter::repeat_n(column, repeat.min(room)));
    }

    (columns, requested > MAX_COLUMNS)
}

/// Parse a single column specifier, returning its multiplier and the column it
/// describes, or `None` when `spec` is not a valid column specifier.
///
/// A column specifier is positional, and every part is optional, but the whole
/// record must be consumed (Asciidoctor's `ColumnSpecRx`):
///
/// ```text
/// <multiplier>*<horizontal><vertical><width><style>
/// ```
///
/// * The multiplier is a count followed by `*`; it defaults to 1.
/// * The horizontal alignment operator is `<`, `>`, or `^`.
/// * The vertical alignment operator is a dot followed by `<`, `>`, or `^`. A
///   dot directly after a horizontal alignment operator may stand alone (`^.`).
/// * The width is either the special autowidth value `~` (sizing the column to
///   its content) or an integer, optionally followed by `%`. A missing (or
///   zero) width falls back to the default width.
/// * The style operator is a single lowercase letter. A recognized letter (`a`,
///   `d`, `e`, `h`, `l`, `m`, or `s`) sets the style; any other leaves the
///   style at its default.
fn parse_col_spec(spec: &str) -> Option<(usize, TableColumn)> {
    let b = spec.as_bytes();
    let digits_from = |start: usize| {
        let mut end = start;
        while b.get(end).is_some_and(u8::is_ascii_digit) {
            end += 1;
        }
        end
    };

    // Multiplier. A count too large to represent falls back to 1.
    let mut i = 0;
    let mut repeat = 1;
    let digits_end = digits_from(0);
    if digits_end > 0 && b.get(digits_end) == Some(&b'*') {
        repeat = spec
            .get(..digits_end)
            .and_then(|digits| digits.parse().ok())
            .unwrap_or(1);
        i = digits_end + 1;
    }

    let h_align_at = |pos: usize| match b.get(pos) {
        Some(b'<') => Some(HorizontalAlignment::Left),
        Some(b'^') => Some(HorizontalAlignment::Center),
        Some(b'>') => Some(HorizontalAlignment::Right),
        _ => None,
    };

    let v_align_at = |pos: usize| match b.get(pos) {
        Some(b'<') => Some(VerticalAlignment::Top),
        Some(b'^') => Some(VerticalAlignment::Middle),
        Some(b'>') => Some(VerticalAlignment::Bottom),
        _ => None,
    };

    // Horizontal alignment operator, then the vertical one (introduced by a
    // dot).
    let mut h_align = HorizontalAlignment::Left;
    let mut v_align = VerticalAlignment::Top;
    if let Some(align) = h_align_at(i) {
        h_align = align;
        i += 1;
        if b.get(i) == Some(&b'.') {
            i += 1;
            if let Some(align) = v_align_at(i) {
                v_align = align;
                i += 1;
            }
        }
    } else if b.get(i) == Some(&b'.')
        && let Some(align) = v_align_at(i + 1)
    {
        v_align = align;
        i += 2;
    }

    // Width: the special value `~` marks the column as autowidth (sized to its
    // content); otherwise an integer with an optional percent sign.
    let mut autowidth = false;
    let mut width = TableColumn::default().width;
    if b.get(i) == Some(&b'~') {
        autowidth = true;
        i += 1;
    } else {
        let digits_end = digits_from(i);
        if digits_end > i {
            if let Some(parsed) = spec
                .get(i..digits_end)
                .and_then(|digits| digits.parse::<usize>().ok())
                && parsed > 0
            {
                width = parsed;
            }
            i = digits_end;
            if b.get(i) == Some(&b'%') {
                i += 1;
            }
        }
    }

    // Style operator, in the last position.
    let mut style = ColumnStyle::Default;
    if let Some(&c) = b.get(i)
        && c.is_ascii_lowercase()
    {
        style = match c {
            b'a' => ColumnStyle::AsciiDoc,
            b'e' => ColumnStyle::Emphasis,
            b'h' => ColumnStyle::Header,
            b'l' => ColumnStyle::Literal,
            b'm' => ColumnStyle::Monospace,
            b's' => ColumnStyle::Strong,
            _ => ColumnStyle::Default,
        };
        i += 1;
    }

    (i == b.len()).then_some((
        repeat,
        TableColumn {
            width,
            autowidth,
            h_align,
            v_align,
            style,
        },
    ))
}

/// The span, alignment, and style overrides parsed from a
/// [cell specifier](RawCell::spec).
///
/// Each alignment and style field is `None` when the corresponding operator is
/// absent from the specifier, in which case the cell inherits that alignment
/// (or style) from its column. `colspan` and `rowspan` are the number of
/// columns and rows the cell spans; they default to `1` (no span). `repeat` is
/// the duplication factor — the number of consecutive cells the content is
/// cloned into — and defaults to `1` (no duplication).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct CellSpec {
    h_align: Option<HorizontalAlignment>,
    v_align: Option<VerticalAlignment>,
    style: Option<ColumnStyle>,
    colspan: usize,
    rowspan: usize,
    repeat: usize,
}

impl Default for CellSpec {
    fn default() -> Self {
        Self {
            h_align: None,
            v_align: None,
            style: None,
            colspan: 1,
            rowspan: 1,
            repeat: 1,
        }
    }
}

/// A single PSV cell as located by [`scan_cells`]: its [specifier](CellSpec),
/// the range of its raw (untrimmed) content in the table's
/// [text](TableText::as_str), and whether its separator begins a line.
struct ScannedCell {
    spec: CellSpec,
    range: Range<usize>,

    /// `true` when the cell's separator (and any specifier in front of it) is
    /// preceded on its line only by spaces or tabs.
    starts_line: bool,
}

/// A single PSV cell ready to be built: the operators from its specifier, the
/// raw (untrimmed) span of its content, and, when a line comment was removed
/// from inside that span, the text that remains (see [`TableText::content`]).
#[derive(Clone)]
struct RawCell<'src> {
    spec: CellSpec,
    content: Span<'src>,
    filtered: Option<String>,
}

/// The largest number of cells a single duplication factor (`<n>*`) is allowed
/// to expand into.
///
/// A duplicated cell is materialized as `<n>` independent cells, so the factor
/// is an amplification: a dozen source bytes such as `1000000000*` would
/// otherwise request a billion `RawCell`s (a multi-gigabyte allocation).
/// Capping the per-specifier factor bounds that amplification while leaving any
/// realistic table — which never duplicates a cell more than a handful of times
/// — untouched. (This is the one point where the implementation diverges from
/// Asciidoctor, which expands the literal factor however large.)
const MAX_DUPLICATION_FACTOR: usize = 1_000;

/// The largest number of columns a table is allowed to have.
///
/// Every column is materialized as a [`TableColumn`] before any row is read, so
/// a column count is an amplification: `cols="100000000"`, a multiplier such
/// as `cols="100000000*"`, or a first-row cell spanning `100000000+` columns
/// would otherwise request a multi-gigabyte allocation from a few source bytes.
/// A count above this limit is clamped, with a
/// [`TableColumnCountClamped`](WarningKind::TableColumnCountClamped) warning.
/// No realistic table comes near it. (Asciidoctor, by contrast, expands the
/// literal count however large.)
const MAX_COLUMNS: usize = 1_000;

/// Expand each duplicated cell into the `<n>` independent cells it represents.
///
/// A cell specifier with a duplication factor (`<n>*`) clones the cell's
/// content and properties into `<n>` consecutive cells. Each clone is an
/// ordinary single-slot cell (colspan and rowspan of 1), so expanding here —
/// before the grid is walked — lets the clones flow into rows exactly like
/// cells the author typed out by hand. A duplication factor of zero produces no
/// cells, dropping the original (matching Asciidoctor). A cell with no
/// duplication factor has a `repeat` of 1 and so passes through unchanged. The
/// factor is clamped to [`MAX_DUPLICATION_FACTOR`] so a hostile specifier can't
/// trigger a runaway allocation.
fn expand_duplicates(cells: Vec<RawCell<'_>>) -> Vec<RawCell<'_>> {
    // The common case is no duplication at all, so only the clones beyond the
    // first add to the count.
    let extra: usize = cells
        .iter()
        .map(|c| c.spec.repeat.min(MAX_DUPLICATION_FACTOR).saturating_sub(1))
        .sum();

    let mut expanded = Vec::with_capacity(cells.len() + extra);
    for cell in cells {
        let repeat = cell.spec.repeat.min(MAX_DUPLICATION_FACTOR);
        expanded.extend(std::iter::repeat_n(cell, repeat));
    }

    expanded
}

/// Scan a table's [text](TableText::as_str) for PSV cell boundaries,
/// returning the [specifier](CellSpec), the range of the raw (untrimmed)
/// content, and the line-start flag of each cell.
///
/// Every unescaped occurrence of the table's `separator` (the vertical bar
/// (`|`) by default, the exclamation mark (`!`) for a nested table, or any
/// string set with the `separator` attribute, e.g. the broken bar `¦`) is a
/// cell boundary, matching Asciidoctor. The token immediately preceding a
/// separator is treated as that cell's [specifier](CellSpec) (e.g. `^`, `2+`,
/// `.>`) only when it parses as one (see [`parse_cell_spec`]) *and* is anchored
/// at the line start or preceded by whitespace; otherwise the token is ordinary
/// content of the preceding cell and the separator is a plain boundary (so the
/// `a` in `|a|b` is content, not a style operator). Non-blank content before
/// the first boundary is recovered as a cell of its own, whose range is also
/// returned so the caller can warn about the missing leading separator.
///
/// A separator immediately preceded by a backslash (e.g. `\|`) is escaped: it
/// is literal content rather than a boundary, and the backslash is stripped
/// later in [`TableCell::parse`]. Only the single byte before the separator is
/// inspected, so `\\|` is also read as an escaped separator — matching
/// Asciidoctor, whose check is likewise the single-character
/// `pre_match.end_with? '\'`.
fn scan_cells(data: &str, separator: &str) -> (Vec<ScannedCell>, Option<Range<usize>>) {
    let bytes = data.as_bytes();
    let len = bytes.len();

    // A zero-length separator would never advance; treat it as a single byte to
    // stay safe. (The resolver never produces an empty separator.)
    let sep_len = separator.len().max(1);

    let mut cells: Vec<ScannedCell> = vec![];

    // The content start, specifier, and line-start flag of the cell currently
    // being accumulated.
    let mut content_start: Option<usize> = None;
    let mut cur_spec = CellSpec::default();
    let mut cur_starts_line = false;

    // The range of a cell recovered from content that precedes the first
    // separator (see below); `Some` drives a missing-leading-separator warning.
    let mut recovered: Option<Range<usize>> = None;

    let mut i = 0;
    while i < len {
        if data
            .get(i..)
            .is_some_and(|rest| rest.starts_with(separator))
        {
            // A separator immediately preceded by a backslash is escaped: it is
            // literal content, not a cell boundary. The backslash is stripped
            // from the cell later (see `TableCell::parse`).
            if i > 0 && bytes.get(i - 1).copied() == Some(b'\\') {
                i += sep_len;
                continue;
            }

            // Walk back to the start of the token directly preceding this
            // separator. The token (a possible cell specifier) runs back to the
            // previous whitespace, tab, or newline, or to the start of the
            // region.
            let mut tok_start = i;
            while tok_start > 0
                && !matches!(
                    bytes.get(tok_start - 1).copied(),
                    Some(b' ' | b'\t' | b'\n')
                )
            {
                tok_start -= 1;
            }

            let token = data.get(tok_start..i).unwrap_or_default();
            let spec = if token.is_empty() {
                Some(CellSpec::default())
            } else {
                parse_cell_spec(token)
            };

            // Every unescaped separator is a cell boundary (matching
            // Asciidoctor). When the token is empty or a valid specifier it
            // belongs to the *next* cell, so the previous cell's content ends
            // before the token. Otherwise the token is ordinary content of the
            // previous cell (e.g. the `a` in `|a|b`, where `a` is not preceded
            // by whitespace and so is not a specifier), the separator is plain,
            // and the next cell takes the default specifier.
            let (content_end, next_spec) = match spec {
                Some(spec) => (tok_start, spec),
                None => (i, CellSpec::default()),
            };

            // The next cell starts its line when its specifier (or, without
            // one, its separator) is preceded on the line only by spaces or
            // tabs.
            let mut line_start = tok_start;
            while line_start > 0 && matches!(bytes.get(line_start - 1).copied(), Some(b' ' | b'\t'))
            {
                line_start -= 1;
            }
            let next_starts_line = spec.is_some()
                && (line_start == 0 || bytes.get(line_start - 1).copied() == Some(b'\n'));

            match content_start {
                Some(start) => {
                    // The separating whitespace, included in the range, is
                    // trimmed later in `TableCell::parse`.
                    cells.push(ScannedCell {
                        spec: cur_spec,
                        range: start..content_end,
                        starts_line: cur_starts_line,
                    });
                }

                None => {
                    // No cell has been opened yet, so this is the table's first
                    // separator. Non-blank content in front of it means the
                    // first cell is missing its leading separator; recover that
                    // content as the first cell (with the default specifier)
                    // and record its range so the caller can warn, matching
                    // Asciidoctor.
                    let leading = data.get(..content_end).unwrap_or_default();
                    if !leading.trim().is_empty() {
                        cells.push(ScannedCell {
                            spec: CellSpec::default(),
                            range: 0..content_end,
                            starts_line: false,
                        });
                        recovered = Some(0..content_end);
                    }
                }
            }

            cur_spec = next_spec;
            cur_starts_line = next_starts_line;
            content_start = Some(i + sep_len);
            i += sep_len;
            continue;
        }

        i += 1;
    }

    match content_start {
        Some(start) => cells.push(ScannedCell {
            spec: cur_spec,
            range: start..len,
            starts_line: cur_starts_line,
        }),

        // A table without any separator is recovered the same way: all of its
        // (non-blank) text is a single cell.
        None if !data.trim().is_empty() => {
            cells.push(ScannedCell {
                spec: CellSpec::default(),
                range: 0..len,
                starts_line: false,
            });
            recovered = Some(0..len);
        }

        None => {}
    }

    (cells, recovered)
}

/// Parse a cell specifier, returning its [span and overrides](CellSpec), or
/// `None` if `token` is not a valid cell specifier.
///
/// A cell specifier is positional and every part is optional, but the whole
/// token must be consumed for it to be valid:
///
/// ```text
/// <factor><span or duplication operator><horizontal><vertical><style>
/// ```
///
/// * The factor and span/duplication operator are an optional count (e.g. `2`,
///   `2.3`, `.3`) that, when present, must be followed by `+` (span) or `*`
///   (duplication). Neither operator is valid without a count, so the ` +` that
///   ends the text in `|a +|b` is a hard line break. For a span the factor is
///   interpreted as the cell's colspan and rowspan (a missing column or row
///   count defaults to 1). For a duplication the column part of the factor is
///   the duplication count — the number of consecutive cells the content is
///   cloned into — and any row part is ignored; a duplicated cell keeps a
///   colspan and rowspan of 1.
/// * The horizontal alignment operator is `<`, `>`, or `^`.
/// * The vertical alignment operator is a dot followed by `<`, `>`, or `^`.
/// * The style operator is a single lowercase letter in the last position. A
///   recognized operator (`a`, `d`, `e`, `h`, `l`, `m`, or `s`) overrides the
///   column's style on this cell. Any other single lowercase letter still
///   locates the separator but leaves the style at `None`, so the cell inherits
///   its column's style (matching Asciidoctor, which ignores an unrecognized
///   style operator).
fn parse_cell_spec(token: &str) -> Option<CellSpec> {
    let b = token.as_bytes();
    let mut i = 0;

    // Optional span/duplication: an optional span factor followed by `+` (span)
    // or `*` (duplication). The factor is a column count, an optional dot, and
    // an optional row count (`<n>`, `.<n>`, or `<n>.<n>`). The factor and its
    // operator are committed only together, and only when the factor has a
    // digit; otherwise they remain and the token fails the full-consumption
    // check below.
    let mut colspan = 1;
    let mut rowspan = 1;
    let mut repeat = 1;
    let col_start = i;

    let mut j = i;
    while matches!(b.get(j).copied(), Some(c) if c.is_ascii_digit()) {
        j += 1;
    }

    let col_end = j;
    let mut has_dot = false;

    let mut row_start = j;
    if b.get(j).copied() == Some(b'.') {
        has_dot = true;
        j += 1;
        row_start = j;
        while matches!(b.get(j).copied(), Some(c) if c.is_ascii_digit()) {
            j += 1;
        }
    }

    let row_end = j;
    let has_factor = col_end > col_start || row_end > row_start;

    match b.get(j).copied().filter(|_| has_factor) {
        // Span: the factor is interpreted as a colspan and rowspan. A missing
        // column or row count defaults to 1, so `2+` spans two columns, `.3+`
        // spans three rows, and `2.3+` spans a 2x3 block.
        Some(b'+') => {
            // The factor consists only of ASCII digits and dots, so these
            // ranges are always valid `str` slices.
            let col_digits = token.get(col_start..col_end).unwrap_or_default();
            if !col_digits.is_empty() {
                colspan = col_digits.parse().unwrap_or(1);
            }
            if has_dot {
                let row_digits = token.get(row_start..row_end).unwrap_or_default();
                if !row_digits.is_empty() {
                    rowspan = row_digits.parse().unwrap_or(1);
                }
            }
            i = j + 1;
        }

        // Duplication: the factor is interpreted as a duplication count, so the
        // cell's content and properties are cloned into `<n>` consecutive
        // cells. Only the column part of the factor is the count; any row part
        // (`<n>.<n>`) is ignored, matching Asciidoctor. A missing column count
        // (`.<n>`) defaults to 1. Unlike a span, a duplication leaves `colspan`
        // and `rowspan` at 1: each clone is an ordinary single-slot cell.
        Some(b'*') => {
            let col_digits = token.get(col_start..col_end).unwrap_or_default();
            if !col_digits.is_empty() {
                repeat = col_digits.parse().unwrap_or(1);
            }
            i = j + 1;
        }

        _ => {}
    }

    // Optional horizontal alignment operator.
    let mut h_align = None;
    match b.get(i).copied() {
        Some(b'<') => {
            h_align = Some(HorizontalAlignment::Left);
            i += 1;
        }

        Some(b'>') => {
            h_align = Some(HorizontalAlignment::Right);
            i += 1;
        }

        Some(b'^') => {
            h_align = Some(HorizontalAlignment::Center);
            i += 1;
        }

        _ => {}
    }

    // Optional vertical alignment operator, introduced by a dot. A dot
    // directly after a horizontal alignment operator may also stand alone
    // (`^.`), as Asciidoctor's `CellSpecStartRx` allows.
    let mut v_align = None;
    if b.get(i).copied() == Some(b'.') {
        match b.get(i + 1).copied() {
            Some(b'<') => {
                v_align = Some(VerticalAlignment::Top);
                i += 2;
            }

            Some(b'>') => {
                v_align = Some(VerticalAlignment::Bottom);
                i += 2;
            }

            Some(b'^') => {
                v_align = Some(VerticalAlignment::Middle);
                i += 2;
            }

            _ if h_align.is_some() => {
                i += 1;
            }

            _ => {}
        }
    }

    // Optional style operator: a single lowercase letter in the last position.
    // A recognized letter overrides the column's style; any other lowercase
    // letter is consumed (so the separator is still located) but leaves the
    // style at `None`, so the cell inherits its column's style.
    let mut style = None;
    if let Some(c) = b.get(i).copied()
        && c.is_ascii_lowercase()
    {
        style = match c {
            b'a' => Some(ColumnStyle::AsciiDoc),
            b'd' => Some(ColumnStyle::Default),
            b'e' => Some(ColumnStyle::Emphasis),
            b'h' => Some(ColumnStyle::Header),
            b'l' => Some(ColumnStyle::Literal),
            b'm' => Some(ColumnStyle::Monospace),
            b's' => Some(ColumnStyle::Strong),
            _ => None,
        };
        i += 1;
    }

    // The token is a cell specifier only if it was consumed in its entirety.
    if i == b.len() {
        Some(CellSpec {
            h_align,
            v_align,
            style,
            colspan,
            rowspan,
            repeat,
        })
    } else {
        None
    }
}

/// Trim a PSV cell's content according to its [style](ColumnStyle), matching
/// Asciidoctor's `Table::Cell` initializer:
///
/// * A [`Literal`](ColumnStyle::Literal) cell has its trailing whitespace
///   removed and any leading blank lines stripped, but the leading indentation
///   of its first content line is preserved (so an indented literal cell keeps
///   its indentation).
/// * An [`AsciiDoc`](ColumnStyle::AsciiDoc) cell likewise removes trailing
///   whitespace; if the remaining content begins with a newline it strips the
///   leading blank lines (preserving the first content line's indentation, so a
///   leading-indented line is interpreted as a literal block), otherwise it
///   strips the leading whitespace.
/// * Every other style has all surrounding whitespace removed.
fn trim_cell_content(s: Span<'_>, style: ColumnStyle) -> Span<'_> {
    s.slice(trim_cell_range(s.data(), style))
}

/// Returns the range of `data` that [`trim_cell_content`] keeps for a cell of
/// the given `style`.
fn trim_cell_range(data: &str, style: ColumnStyle) -> Range<usize> {
    let end = data.trim_end().len();
    let kept = data.get(..end).unwrap_or_default();
    match style {
        ColumnStyle::Literal => leading_line_ends_len(kept)..end,

        ColumnStyle::AsciiDoc => {
            let start = leading_line_ends_len(kept);
            if start > 0 {
                start..end
            } else {
                (end - kept.trim_start().len())..end
            }
        }

        _ => trim_range(data, 0..data.len()),
    }
}

/// Returns the length of the run of line endings (`\n` or `\r\n`) at the
/// start of `data`, i.e. of the empty lines that lead it.
///
/// Asciidoctor's reader has already removed each line's line ending (CRLF or
/// LF) and joined the lines with LF, so a leading `\r\n` counts as one line
/// ending, just as a leading `\n` does. A `\r` that is not followed by `\n`
/// is content and ends the run.
fn leading_line_ends_len(data: &str) -> usize {
    let mut start = 0;
    while let Some(rest) = data.get(start..) {
        if rest.starts_with('\n') {
            start += 1;
        } else if rest.starts_with("\r\n") {
            start += 2;
        } else {
            break;
        }
    }
    start
}

/// Returns `true` when `line` begins a new PSV cell, i.e. it contains the
/// separator and the text before the first separator (after any leading
/// whitespace) is either empty or a valid cell specifier. A line that continues
/// the previous cell returns `false`.
fn psv_line_starts_cell(line: &str, separator: &str) -> bool {
    match line.find(separator) {
        Some(pos) => {
            let prefix = line[..pos].trim_start();
            prefix.is_empty() || parse_cell_spec(prefix).is_some()
        }
        None => false,
    }
}

/// Returns `true` when `line` contains an odd number of double quotes, i.e. it
/// opens a quoted CSV/TSV value that is not closed on the same line.
fn line_has_unclosed_quote(line: &str) -> bool {
    line.bytes().filter(|&b| b == b'"').count() % 2 == 1
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::{
        AsciiDocCell, CellDocument, CellStore, OwnedCell, ResolvedAttributes, TocConfig,
        absolute_cell_directive_origin,
    };
    use crate::{
        Span,
        content::{FootnoteDeferred, XrefTemplatePiece},
        document::{FootnoteEntry, title_refs::ResolvedTitles},
        parser::{
            HtmlInlineRenderer, ReferenceResolver, ReferenceWarnings, ResolutionContext,
            ResolvedReference, SourceLine,
        },
    };

    #[test]
    fn absolute_cell_directive_origin_resolves_locations() {
        let cell_origin = SourceLine::new_included(Some("outer.adoc".to_owned()), 5);

        // No deferred origin (e.g. an unresolved include target): stays None.
        assert_eq!(
            absolute_cell_directive_origin(None, Some(&cell_origin)),
            None
        );

        // A different file (included content): kept as-is — its line is already
        // absolute within that file.
        assert_eq!(
            absolute_cell_directive_origin(
                Some(SourceLine::new_included(Some("inc.adoc".to_owned()), 3)),
                Some(&cell_origin)
            ),
            Some(SourceLine::new_included(Some("inc.adoc".to_owned()), 3))
        );

        // The cell's own file, first line (pass-relative line 1): resolves to
        // the cell's own location.
        assert_eq!(
            absolute_cell_directive_origin(
                Some(SourceLine::new_included(Some("outer.adoc".to_owned()), 1)),
                Some(&cell_origin)
            ),
            Some(SourceLine::new_included(Some("outer.adoc".to_owned()), 5))
        );

        // The cell's own file, a later line (pass-relative line 3): translated
        // to two lines past the cell's first line — not collapsed onto
        // line 5.
        assert_eq!(
            absolute_cell_directive_origin(
                Some(SourceLine::new_included(Some("outer.adoc".to_owned()), 3)),
                Some(&cell_origin)
            ),
            Some(SourceLine::new_included(Some("outer.adoc".to_owned()), 7))
        );

        // With no resolved cell origin, the deferred origin is kept unchanged.
        assert_eq!(
            absolute_cell_directive_origin(Some(SourceLine::new(None, 2)), None),
            Some(SourceLine::new(None, 2))
        );
    }

    /// A resolver that resolves nothing; the owned-cell resolution path under
    /// test carries no references, so it is never actually consulted.
    struct NoopResolver;

    impl ReferenceResolver for NoopResolver {
        fn resolve(&self, _context: &ResolutionContext<'_>) -> Option<ResolvedReference> {
            None
        }
    }

    /// When an owned (include-expanded) AsciiDoc cell is shared behind more
    /// than one `Arc` reference, `resolve_references` cannot obtain a
    /// mutable borrow of the store and leaves it untouched rather than
    /// panicking. Production code resolves while the cell is its sole
    /// owner, so this defensive branch is exercised here by deliberately
    /// holding a second reference.
    ///
    /// The cell's footnotes are resolved in the *same* guarded branch as its
    /// blocks, so they share this behavior exactly: a shared owned cell leaves
    /// both its blocks and its footnotes untouched — they never diverge (one
    /// re-resolved while the other stays stale).
    #[test]
    fn resolve_references_skips_shared_owned_cell() {
        let store = CellStore::Owned(Arc::new(OwnedCell::new(String::new(), |_source| {
            CellDocument {
                title: None,
                id: None,
                inline: false,
                toc: TocConfig::disabled(),
                blocks: vec![],
                attributes: ResolvedAttributes::default(),

                // A footnote that still carries deferred cross-reference state:
                // resolving it would rebuild `text` from the template
                // (`RESOLVED`), so the sentinel `text` below changes if — and
                // only if — the shared cell is mistakenly resolved.
                footnotes: vec![FootnoteEntry {
                    index: "1".to_string(),
                    id: None,
                    text: "UNRESOLVED".to_string(),
                    deferred: Some(Box::new(FootnoteDeferred::new(
                        vec![XrefTemplatePiece::Literal("RESOLVED".to_string())],
                        vec![],
                        crate::Parser::default().render_snapshot(),
                    ))),
                    location: None,
                }],
            }
        })));
        let mut cell = AsciiDocCell { store };

        // Hold a second reference to the same store so `Arc::get_mut` fails.
        let shared = cell.clone();

        let mut warnings = ReferenceWarnings::default();

        cell.resolve_references(
            &ResolvedTitles::unwalked(None),
            &NoopResolver,
            &HtmlInlineRenderer::new(),
            &mut warnings,
            Span::new(""),
        );

        // Resolution was skipped silently: no warnings, and the two references
        // still describe the same (unmodified) cell.
        assert!(warnings.host.is_empty());
        assert!(warnings.doc.is_empty());
        assert_eq!(cell, shared);

        // The footnote was left untouched too: its text keeps the
        // pre-resolution sentinel rather than the rebuilt `RESOLVED` value.
        let footnote_texts: Vec<&str> = cell.footnotes().iter().map(|f| f.text.as_str()).collect();
        assert_eq!(footnote_texts, ["UNRESOLVED"]);
    }

    mod unresolved_directive_in_asciidoc_cell {
        #![allow(clippy::indexing_slicing)]

        use crate::{
            parser::{
                IncludeContent, IncludeContext, IncludeFileHandler, IncludeResolution, SourceLine,
            },
            tests::prelude::{inline_file_handler::InlineFileHandler, *},
        };

        // The faithful port of Ruby Asciidoctor `tables_test.rb` 1728 (an
        // unresolved directive in a cell reached via an outer `include::`)
        // lives in `tests::asciidoctor_rb::tables_test`. These are
        // additional regression tests for the same fix, kept next to
        // the code under test.

        // The table is in the primary document itself, so the unresolved
        // directive is attributed to the root file (not an included one).
        #[test]
        fn root_document_cell_reports_root_cursor() {
            // No include handler: `does-not-exist.adoc` cannot be resolved.
            let doc = Parser::default()
                .with_safe_mode(SafeMode::Server)
                .parse("|===\na|include::does-not-exist.adoc[]\n|===");

            assert_rendered_contains(&doc, "Unresolved directive in (root file)");

            let warnings: Vec<_> = doc.warnings().collect();
            assert_eq!(warnings.len(), 1);
            assert_eq!(
                warnings[0].kind,
                WarningKind::IncludeFileNotFound {
                    target: "does-not-exist.adoc".to_string()
                }
            );

            // The directive is on line 2 of the primary document.
            assert_eq!(
                doc.source_map()
                    .original_file_and_line(warnings[0].location.line()),
                Some(SourceLine::new(None, 2))
            );
        }

        // A table nested inside a *borrowed* AsciiDoc cell (one whose own
        // content is not include-expanded) is still parsed in place
        // from the document source, so an unresolved directive in the
        // inner cell maps through the document source map like any
        // other. Here the whole document is the root file, so the
        // cursor is the root file at the inner directive's line.
        #[test]
        fn nested_table_cell_maps_through_document_source() {
            let doc = Parser::default()
                .with_safe_mode(SafeMode::Server)
                .parse("|===\na|\n!===\na!include::does-not-exist.adoc[]\n!===\n|===");

            assert_rendered_contains(&doc, "Unresolved directive in (root file)");

            let warnings: Vec<_> = doc.warnings().collect();
            assert_eq!(warnings.len(), 1);
            assert_eq!(
                warnings[0].kind,
                WarningKind::IncludeFileNotFound {
                    target: "does-not-exist.adoc".to_string()
                }
            );

            // The inner directive is on line 4 of the primary document.
            assert_eq!(
                doc.source_map()
                    .original_file_and_line(warnings[0].location.line()),
                Some(SourceLine::new(None, 4))
            );
        }

        // Greptile #639: a table nested inside a (borrowed) cell of an
        // *included* file must attribute an inner unresolved directive
        // to that included file, not the root file.
        #[test]
        fn nested_table_cell_in_included_file_reports_include_cursor() {
            let handler = InlineFileHandler::from_pairs([(
                "outer.adoc",
                "|===\na|\n!===\na!include::does-not-exist.adoc[]\n!===\n|===",
            )]);
            let doc = Parser::default()
                .with_safe_mode(SafeMode::Server)
                .with_include_file_handler(handler)
                .parse("include::outer.adoc[]");

            assert_rendered_contains(&doc, "Unresolved directive in outer.adoc");

            let warnings: Vec<_> = doc.warnings().collect();
            assert_eq!(warnings.len(), 1);
            assert_eq!(
                warnings[0].kind,
                WarningKind::IncludeFileNotFound {
                    target: "does-not-exist.adoc".to_string()
                }
            );

            // The inner directive is on line 4 of `outer.adoc`.
            assert_eq!(
                doc.source_map()
                    .original_file_and_line(warnings[0].location.line()),
                Some(SourceLine::new_included(Some("outer.adoc".to_string()), 4))
            );
        }

        // Regression test for
        // https://github.com/asciidoc-rs/asciidoc-parser/issues/1157 (see also
        // the Greptile review on the PR that fixed it): an AsciiDoc cell that
        // itself came from an included file (`partials/outer.adoc`, reached via
        // a top-level `include::partials/outer.adoc[]`) is re-preprocessed from
        // its own owned source, starting a fresh depth-1 pass. A further
        // `include::` directive written directly in that cell must still
        // resolve relative to `partials/` — the *cell's own* origin directory —
        // not relative to nothing, which is only correct for a directive
        // written directly in the primary document. A directory-aware handler
        // (unlike `InlineFileHandler`, which ignores the containing file)
        // proves this: only the correctly joined path resolves at each level.
        #[test]
        fn include_in_asciidoc_cell_resolves_relative_to_the_cells_own_include_origin() {
            #[derive(Debug)]
            struct DirRelativeHandler {
                files: HashMap<&'static str, &'static str>,
            }

            impl IncludeFileHandler for DirRelativeHandler {
                fn resolve_target(&self, context: &IncludeContext<'_>) -> IncludeResolution {
                    let source = context.source();
                    let target = context.target();
                    let dir = source.and_then(|s| s.rfind('/').map(|i| &s[..i]));
                    let path = match dir {
                        Some(dir) => format!("{dir}/{target}"),
                        None => target.to_owned(),
                    };
                    self.files
                        .get(path.as_str())
                        .map_or(IncludeResolution::NotFound, |v| {
                            IncludeResolution::Found(IncludeContent::new(*v))
                        })
                }
            }

            let handler = DirRelativeHandler {
                files: HashMap::from([
                    ("partials/outer.adoc", "|===\na|include::inner.adoc[]\n|==="),
                    ("partials/inner.adoc", "include::deeper.adoc[]"),
                    ("partials/deeper.adoc", "Deepest content."),
                ]),
            };

            let doc = Parser::default()
                .with_safe_mode(SafeMode::Server)
                .with_include_file_handler(handler)
                .parse("include::partials/outer.adoc[]");

            assert_rendered_contains(&doc, "Deepest content.");
        }

        // A table nested inside an *owned* (include-expanded) cell is parsed
        // from that cell's private source, whose spans index the cell's
        // own source map rather than the document's. An unresolved
        // directive in the inner cell is resolved against that owned
        // source map: it is rendered naming the file it came from, and
        // its warning carries a pre-resolved origin (`Warning::origin`)
        // pointing at that file and line, anchored to the
        // enclosing document-level cell's directive line. Fixes
        // https://github.com/asciidoc-rs/asciidoc-parser/issues/641.
        #[test]
        fn unresolved_directive_inside_owned_cell_source_reports_origin() {
            // `cell.adoc` is pulled in as the top cell's owned source; it holds
            // a nested table (so its cells use the `!` separator)
            // whose own cell has an unresolvable include on its
            // line 2.
            let handler = InlineFileHandler::from_pairs([(
                "cell.adoc",
                "!===\na!include::does-not-exist.adoc[]\n!===",
            )]);
            let doc = Parser::default()
                .with_safe_mode(SafeMode::Server)
                .with_include_file_handler(handler)
                .parse("|===\na|include::cell.adoc[]\n|===");

            // The inner directive is expanded into an "Unresolved directive"
            // message that now names the file the directive actually came from
            // (`cell.adoc`), not the root file.
            assert_rendered_contains(
                &doc,
                "Unresolved directive in cell.adoc - include::does-not-exist.adoc[]",
            );

            // A single warning is reported (rather than dropped).
            let warnings: Vec<_> = doc.warnings().collect();
            assert_eq!(warnings.len(), 1);
            assert_eq!(
                warnings[0].kind,
                WarningKind::IncludeFileNotFound {
                    target: "does-not-exist.adoc".to_string()
                }
            );

            // The directive lives in privately-expanded cell content that no
            // document span maps to, so its true cursor is carried directly on
            // the warning: `cell.adoc` line 2.
            assert_eq!(
                warnings[0].origin,
                Some(SourceLine::new_included(Some("cell.adoc".to_string()), 2))
            );

            // Its `source` span is a best-effort anchor into the document — the
            // enclosing cell's `include::cell.adoc[]` directive line (line 2 of
            // the root document) — so it still resolves to a real cursor.
            assert_eq!(
                doc.source_map()
                    .original_file_and_line(warnings[0].location.line()),
                Some(SourceLine::new(None, 2))
            );
        }

        #[test]
        fn duplicate_inline_anchor_in_borrowed_cell_reports_warning() {
            let doc = Parser::default().parse(
                "[#in-use]\n\
                 registered\n\
                 \n\
                 [cols=1a]\n\
                 |===\n\
                 |[[in-use]]duplicate\n\
                 |===",
            );

            let warnings: Vec<_> = doc.warnings().collect();
            assert_eq!(warnings.len(), 1);
            assert_eq!(
                warnings[0].kind,
                WarningKind::DuplicateId {
                    id: "in-use".to_string()
                }
            );
            assert_eq!(
                doc.source_map()
                    .original_file_and_line(warnings[0].location.line()),
                Some(SourceLine::new(None, 6))
            );
            assert!(warnings[0].origin.is_none());
        }

        #[test]
        fn duplicate_inline_anchor_in_owned_cell_reports_origin() {
            let handler = InlineFileHandler::from_pairs([("cell.adoc", "[[in-use]]duplicate")]);
            let doc = Parser::default()
                .with_safe_mode(SafeMode::Server)
                .with_include_file_handler(handler)
                .parse(
                    "[#in-use]\n\
                     registered\n\
                     \n\
                     [cols=1a]\n\
                     |===\n\
                     |include::cell.adoc[]\n\
                     |===",
                );

            let warnings: Vec<_> = doc.warnings().collect();
            assert_eq!(warnings.len(), 1);
            assert_eq!(
                warnings[0].kind,
                WarningKind::DuplicateId {
                    id: "in-use".to_string()
                }
            );
            assert_eq!(
                warnings[0].origin,
                Some(SourceLine::new_included(Some("cell.adoc".to_string()), 1))
            );
            assert_eq!(
                doc.source_map()
                    .original_file_and_line(warnings[0].location.line()),
                Some(SourceLine::new(None, 6))
            );
        }
    }

    // Cataloging a leading anchor found in a table cell (issue #543) is covered
    // for header and default-style cells by the ported tests in
    // `tests::asciidoctor_rb::tables_test`. Those styled-column fixtures place
    // the anchor in the first (header) row, and a header cell is always parsed
    // with the default column style — so `cols=1a` never actually parses the
    // anchored value as an AsciiDoc-style cell there. This exercises that
    // missing case directly: a leading anchor in an AsciiDoc-style *body* cell
    // must still be cataloged in the main document.
    mod anchor_in_asciidoc_body_cell {
        use crate::tests::prelude::*;

        #[test]
        fn leading_anchor_in_asciidoc_body_cell_is_cataloged() {
            // Two `|` rows with no blank line between them defeat the implicit-
            // header heuristic (which requires a blank line after the first
            // row), so both cells are AsciiDoc-style *body* cells
            // rather than a header.
            let doc = Parser::default()
                .parse("[cols=1a]\n|===\n|[[foo,Foo]]body anchor\n|second cell\n|===");

            // Guard the premise: the anchored cell is a genuine AsciiDoc-style
            // body cell (each `a` cell renders its content as a nested document
            // in `div.content`), not a header cell — no `th` is
            // produced, and the anchor renders as a target inside
            // the cell.
            assert_css(&doc, "th", 0);
            assert_css(&doc, "table.tableblock td.tableblock > div.content", 2);
            assert_xpath(&doc, "//td//div[@class=\"content\"]//a[@id=\"foo\"]", 1);

            // The leading anchor is cataloged in the main document's catalog.
            assert!(doc.catalog().contains_id("foo"));
        }
    }

    mod section_in_asciidoc_cell {
        //! An AsciiDoc (`a|`) cell is a nested document, so a `== …` line
        //! inside it is a real section heading — even when the table
        //! itself sits inside a delimited block, whose
        //! section-suppression context must not leak into the cell's
        //! nested document.

        use crate::{
            blocks::{Block, BlockSelector, FindBlocks},
            tests::prelude::*,
        };

        fn cell_section_count(input: &str) -> usize {
            Parser::default()
                .parse(input)
                .find_blocks(&BlockSelector::new().traverse_documents(true))
                .filter(|b| matches!(b, Block::Section(_)))
                .count()
        }

        #[test]
        fn section_recognized_in_top_level_cell() {
            assert_eq!(
                cell_section_count("|===\na|\n== Cell Section\n\ncell body\n|===\n"),
                1
            );
        }

        #[test]
        fn section_recognized_in_cell_nested_in_delimited_block() {
            assert_eq!(
                cell_section_count("====\n|===\na|\n== Cell Section\n\ncell body\n|===\n====\n"),
                1
            );
        }
    }
}
