//! Describes conditions where a parse result might be unexpected.
//!
//! Every UTF-8 string is a valid AsciiDoc document, so parsing never fails.
//! Anything ambiguous or likely unintended is reported as a [`Warning`]
//! instead, and a caller is advised to review the warnings a parse produced
//! (see [`Document::warnings`](crate::Document::warnings)).

use thiserror::Error;

use crate::{Span, parser::SourceLine};

/// The severity of a [`Warning`].
///
/// Every diagnostic this parser records is surfaced through
/// [`Document::warnings`](crate::Document::warnings) regardless of severity; a
/// host filters on this value to decide which diagnostics to act on. The
/// variants are ordered from least to most severe, so a host can select "at or
/// above" a threshold with an ordinary comparison — for example, keeping only
/// entries where `warning.severity >= WarningSeverity::Warning` suppresses the
/// low-severity [`Debug`](Self::Debug) and [`Info`](Self::Info) diagnostics.
///
/// A warning's severity is an intrinsic property of its [`WarningKind`]; it is
/// assigned when the warning is constructed and never varies from one
/// occurrence of a given type to another.
///
/// This enum is `non_exhaustive`: further severities may be recognized as the
/// parser grows, so a host matching on it needs a catch-all arm.
#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd, Hash)]
#[non_exhaustive]
pub enum WarningSeverity {
    /// A low-severity diagnostic that a host is expected to suppress by
    /// default. It reports something a host may wish to observe (for example,
    /// via tooling or a verbose mode) but which does not, on its own, suggest
    /// the parse result is wrong. Asciidoctor logs the equivalent messages
    /// below its default `WARN` threshold.
    Debug,

    /// A diagnostic that a host is expected to suppress by default, like
    /// [`Debug`](Self::Debug), but which reports that content was left out as
    /// the document asked (for example, an `opts=optional` include whose file
    /// does not exist). Asciidoctor logs the equivalent messages at its `INFO`
    /// level, which is also below its default `WARN` threshold.
    Info,

    /// A condition where the parse result might be unexpected. This is the
    /// severity of the overwhelming majority of this parser's diagnostics and
    /// the level a host should surface by default.
    Warning,
}

impl std::fmt::Debug for WarningSeverity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            WarningSeverity::Debug => write!(f, "WarningSeverity::Debug"),
            WarningSeverity::Info => write!(f, "WarningSeverity::Info"),
            WarningSeverity::Warning => write!(f, "WarningSeverity::Warning"),
        }
    }
}

/// Describes a possible parse error (i.e. a "warning") and its location.
///
/// In `asciidoc-parser`, all documents are parseable, so this mechanism is used
/// to convey conditions where the parse result might be unexpected.
#[derive(Clone, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub struct Warning<'src> {
    /// Location where the warning was detected.
    pub location: Span<'src>,

    /// Type of warning detected.
    pub kind: WarningKind,

    /// Severity of this warning.
    ///
    /// This is derived from [`kind`](Self::kind) — each [`WarningKind`]
    /// has a fixed severity — so a host can filter the
    /// [`Document::warnings`](crate::Document::warnings) stream by
    /// importance without matching on every individual type. Most diagnostics
    /// are [`WarningSeverity::Warning`]; a handful (such as an unknown block
    /// style or a dropped optional include) are [`WarningSeverity::Debug`] or
    /// [`WarningSeverity::Info`], which a host suppresses by default.
    pub severity: WarningSeverity,

    /// A pre-resolved originating `(file, line)` for this warning, independent
    /// of the document source map.
    ///
    /// This is `None` for the overwhelming majority of warnings: their
    /// [`location`](Self::location) span indexes the (preprocessed) document
    /// source, so the originating file and line are recovered by resolving
    /// `location.line()` through [`Document::source_map`].
    ///
    /// It is `Some` when the warning is about a preprocessor directive that
    /// leaves no line of its own in the document source, such as a dropped
    /// `include::` directive or a malformed conditional. `location` then points
    /// at the place in the document that the directive was removed from.
    ///
    /// It is also `Some` when the warning arises from content that was expanded
    /// *privately* and never appears in the document source — an `include::`
    /// directive buried inside an owned (include-expanded) AsciiDoc table cell.
    /// No document span maps to such a directive, so its true `(file, line)` is
    /// resolved when the warning is raised (against the owning cell's own
    /// source map) and carried here directly. In that case `location` still
    /// points at the enclosing cell's directive line in the document (a
    /// best-effort anchor), but `origin` names where the failing directive
    /// actually lives.
    ///
    /// [`Document::source_map`]: crate::Document::source_map
    pub origin: Option<SourceLine>,
}

impl<'src> Warning<'src> {
    /// Build a warning anchored at `location`, taking its severity from
    /// `kind`'s [`WarningKind::severity`] and leaving
    /// [`origin`](Self::origin) unset. This is the constructor used for the
    /// overwhelming majority of warnings, whose location is recovered from the
    /// document source map.
    pub(crate) fn new(location: Span<'src>, kind: WarningKind) -> Self {
        let severity = kind.severity();

        Self {
            location,
            kind,
            severity,
            origin: None,
        }
    }

    /// Build a warning anchored at `location` and carrying a pre-resolved
    /// [`origin`](Self::origin), taking its severity from `kind`'s
    /// [`WarningKind::severity`]. This is used for the rare warnings that arise
    /// from privately-expanded content with no document span of its own (see
    /// [`origin`](Self::origin)).
    pub(crate) fn with_origin(
        location: Span<'src>,
        kind: WarningKind,
        origin: Option<SourceLine>,
    ) -> Self {
        let severity = kind.severity();

        Self {
            location,
            kind,
            severity,
            origin,
        }
    }
}

impl std::fmt::Display for Warning<'_> {
    /// Formats the warning as its position followed by the [`WarningKind`]'s
    /// own message, e.g. `line 3, column 7: an attribute value is missing its
    /// terminating quote`.
    ///
    /// The position comes from [`location`](Self::location), whose line and
    /// column index the *preprocessed* document source. For a document that
    /// has no `include::` directives (or other preprocessing that adds or
    /// removes lines) that is the same as the input; otherwise, resolve the
    /// span through [`Document::origin_of`] to name the originating file.
    ///
    /// When the warning carries a pre-resolved [`origin`](Self::origin), that
    /// is used instead, since `location` is then only a best-effort anchor:
    /// the output is `file.adoc: line 3: …` (or `line 3: …` when the origin
    /// is the root document). No column is shown in that case because the
    /// origin records only a line.
    ///
    /// This text is meant for people to read; its exact form is not a stable
    /// interface, so a host that needs the parts should read the fields
    /// directly.
    ///
    /// [`Document::origin_of`]: crate::Document::origin_of
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.origin {
            Some(SourceLine {
                file: Some(file),
                line,
                ..
            }) => write!(f, "{file}: line {line}: {}", self.kind),
            Some(SourceLine {
                file: None, line, ..
            }) => write!(f, "line {line}: {}", self.kind),
            None => write!(
                f,
                "line {}, column {}: {}",
                self.location.line(),
                self.location.col(),
                self.kind
            ),
        }
    }
}

/// Type of possible parse error that was detected.
///
/// This enum is `non_exhaustive`: new conditions are recognized as the parser
/// grows, so a host matching on it needs a catch-all arm.
///
/// Every variant that carries a payload does so in named fields, and each such
/// variant is itself `non_exhaustive`, so a later release can attach more
/// context to a warning without breaking a host's patterns. A pattern outside
/// this crate therefore names the fields it reads and ends with `..`:
///
/// ```
/// use asciidoc_parser::warnings::WarningKind;
///
/// fn duplicated_id(kind: &WarningKind) -> Option<&str> {
///     match kind {
///         WarningKind::DuplicateId { id, .. } => Some(id),
///         _ => None,
///     }
/// }
///
/// let doc = asciidoc_parser::Parser::default().parse("[#a]\nOne.\n\n[#a]\nTwo.\n");
/// assert!(doc.warnings().any(|w| duplicated_id(&w.kind) == Some("a")));
/// ```
#[derive(Clone, Eq, Error, Hash, PartialEq)]
#[non_exhaustive]
pub enum WarningKind {
    /// A quoted attribute value ran to the end of its line (or the end of the
    /// attribute list) without a matching closing quote.
    #[error("an attribute value is missing its terminating quote")]
    AttributeValueMissingTerminatingQuote,

    /// A document header was not followed by a blank line, so the line that
    /// follows it can not be parsed as part of the header.
    #[error(
        "document header wasn't terminated by a blank line (this line can't be parsed as part of a document header)"
    )]
    DocumentHeaderNotTerminated,

    /// The `inline` doctype was requested for a document that holds no single
    /// paragraph, verbatim, or raw block to convert.
    #[error(
        "no inline candidate; use the inline doctype to convert a single paragraph, verbatim, or raw block"
    )]
    NoInlineDoctypeCandidate,

    /// A shorthand element attribute marker (`.` for a role, `#` for an ID, or
    /// `%` for an option) was found with no name after it.
    #[error(
        "a shorthand element attribute marker ('.', '#', or '%') was found with no subsequent text"
    )]
    EmptyShorthandName,

    /// The shorthand of a block attribute line gave more than one ID
    /// (`[#a#b]`). The last ID is used and the others are dropped, so a
    /// reference to a dropped ID does not resolve. This is raised once for each
    /// ID after the first.
    #[error("multiple IDs were found in a shorthand element attribute; only the last one is used")]
    MultipleShorthandIds,

    /// The name in a block or inline macro is not a valid identifier.
    #[error("macro name is not a valid identifier")]
    InvalidMacroName,

    /// A media macro (`image::`, `video::`, or `audio::`) was written without
    /// the target that names the media to embed.
    #[error("media macro missing target")]
    MediaMacroMissingTarget,

    /// A macro was written without the `[…]` attribute list that terminates it.
    #[error("macro missing attribute list")]
    MacroMissingAttributeList,

    /// A block macro was written without the `::` that separates its name from
    /// its target.
    #[error("macro missing :: separator")]
    MacroMissingSeparator,

    /// A quoted attribute value in an attribute list was followed by something
    /// other than the comma that separates it from the next attribute.
    #[error("missing comma after quoted attribute value")]
    MissingCommaAfterQuotedAttributeValue,

    /// A delimited block was opened but the matching closing delimiter was
    /// never found, so the block runs to the end of the document.
    #[error("closing marker for delimited block not found")]
    UnterminatedDelimitedBlock,

    /// A block title (`.Title`), block anchor (`[[id]]`) or attribute list
    /// (`[…]`) was found with no block for it to describe: at the end of the
    /// document or of a delimited block.
    ///
    /// As in Asciidoctor, such metadata is dropped: it neither appears as text
    /// nor registers an ID. Asciidoctor drops it silently; this warning exists
    /// so that tooling can point out the dangling lines. (Metadata left
    /// dangling at the end of a list item is dropped without it.)
    #[error("a block title or attribute list was found without a subsequent block")]
    MissingBlockAfterTitleOrAttributeList,

    /// A block anchor (`[[…]]`) was written with no name between its brackets.
    #[error("block anchor name is empty")]
    EmptyBlockAnchorName,

    /// A block anchor (`[[…]]`) names an ID containing characters that are not
    /// permitted in a name.
    #[error("block anchor name contains invalid name characters")]
    InvalidBlockAnchorName,

    /// The document tried to set an attribute that the API caller locked when
    /// it configured the parser. The field is the attribute name.
    #[error("attribute {name:?} can not be modified by document")]
    #[non_exhaustive]
    AttributeValueIsLocked {
        /// The name of the locked attribute.
        name: String,
    },

    /// An ID was assigned to an element when an earlier element had already
    /// registered it. The field is the duplicated ID.
    #[error("duplicate ID: {id:?} is already registered")]
    #[non_exhaustive]
    DuplicateId {
        /// The duplicated ID.
        id: String,
    },

    /// A level-0 section heading (`= Title`) was found somewhere other than the
    /// document header, where this crate does not support it.
    #[error("level 0 section headings not supported")]
    Level0SectionHeadingNotSupported,

    /// A section heading skipped one or more levels below its parent. The
    /// fields are the expected level and the level actually found.
    #[error("section heading level skipped (expected {expected}, found {found})")]
    #[non_exhaustive]
    SectionHeadingLevelSkipped {
        /// The level expected at this point in the document.
        expected: usize,

        /// The level actually found.
        found: usize,
    },

    /// A section heading nests deeper than the deepest supported level. The
    /// field is the level found.
    #[error("section heading level exceeds maximum (maximum 5, found {level})")]
    #[non_exhaustive]
    SectionHeadingLevelExceedsMaximum {
        /// The level found.
        level: usize,
    },

    /// A `leveloffset` shifted a section heading outside the supported range,
    /// so its level was clamped. The fields are the offset level and the level
    /// it was clamped to.
    #[error(
        "section heading level {level} is outside the supported range 1-5; clamped to {clamped}"
    )]
    #[non_exhaustive]
    SectionHeadingLevelOutOfRange {
        /// The heading level after `leveloffset` was applied.
        level: i32,

        /// The supported level it was clamped to.
        clamped: usize,
    },

    /// A `leveloffset` is so large (or so negative) that no authored heading
    /// level could land inside the supported range. The field is the offset.
    #[error("leveloffset {offset} places every section heading outside the supported range 1-5")]
    #[non_exhaustive]
    LeveloffsetExcludesAllHeadingLevels {
        /// The offending `leveloffset`.
        offset: i32,
    },

    /// A special section that does not support nested sections (a `glossary`,
    /// `bibliography`, `colophon`, `dedication`, or `index` section) contains a
    /// subsection. The field is the section's style name. Mirrors Asciidoctor,
    /// which permits subsections only within the `appendix`, `preface`, and
    /// `abstract` special sections.
    #[error("{style} sections do not support nested sections")]
    #[non_exhaustive]
    SpecialSectionCannotHaveNestedSections {
        /// The special section's style name.
        style: String,
    },

    /// An explicitly-numbered list item does not continue the sequence its list
    /// established. The fields are the expected and actual indexes.
    #[error("list item index: expected {expected}, got {actual}")]
    #[non_exhaustive]
    ListItemOutOfSequence {
        /// The index the list's sequence called for.
        expected: String,

        /// The index actually written.
        actual: String,
    },

    /// A callout list item has no matching callout marker in the verbatim block
    /// it annotates. The field is the callout number.
    #[error("no callout found for <{number}>")]
    #[non_exhaustive]
    NoCalloutFound {
        /// The callout number.
        number: usize,
    },

    /// A callout list item does not continue the sequence its list established.
    /// The fields are the expected and actual indexes.
    #[error("callout list item index: expected {expected}, got {actual}")]
    #[non_exhaustive]
    CalloutListItemOutOfSequence {
        /// The index the list's sequence called for.
        expected: usize,

        /// The index actually written.
        actual: usize,
    },

    /// A table row holds more cells than the table's column count allows; the
    /// surplus cell is dropped.
    #[error("dropping table cell because it exceeds the specified number of columns")]
    TableCellExceedsColumnCount,

    /// A quoted field in a CSV-format table was never closed; the cell is set
    /// to empty.
    #[error("unclosed quote in CSV data; setting cell to empty")]
    TableCsvDataHasUnclosedQuote,

    /// A table row does not begin with the cell separator its table uses;
    /// parsing recovers by assuming one.
    #[error("table is missing a leading separator; recovering automatically")]
    TableMissingLeadingSeparator,

    /// A table ended part-way through a row; the cells of that partial row are
    /// dropped.
    #[error("dropping cells from incomplete row; detected end of table")]
    TableIncompleteRowAtEndOfTable,

    /// A table asks for more columns than the parser allows — through its
    /// `cols` attribute, or through the spans and duplication factors of its
    /// first row — so the column count is clamped to the limit (1,000).
    #[error("table column count exceeds the limit of {limit}; clamping to the limit")]
    #[non_exhaustive]
    TableColumnCountClamped {
        /// The limit in effect.
        limit: usize,
    },

    /// A table's `format` attribute is not one of `psv`, `csv`, `tsv`, and
    /// `dsv`; the table is read as `psv`. The field is the attribute's value.
    #[error("illegal table format: {format}")]
    #[non_exhaustive]
    IllegalTableFormat {
        /// The unrecognized format.
        format: String,
    },

    /// The widths of a table's other columns add up to more than 100% where a
    /// column is autowidth (`~`), which leaves no width for that column. The
    /// field is that total.
    #[error("total column width must not exceed 100% when using autowidth columns; got {total}%")]
    #[non_exhaustive]
    TableColumnWidthExceedsMaximum {
        /// The total width of the columns that are not autowidth, in percent.
        total: usize,
    },

    /// An attribute reference (`{name}`) names an attribute that is not set,
    /// under `attribute-missing=warn`. The field is the attribute name.
    #[error("skipping reference to missing attribute: {name}")]
    #[non_exhaustive]
    SkippingReferenceToMissingAttribute {
        /// The name of the missing attribute.
        name: String,
    },

    /// A `stem:` macro named a substitution type that is not recognized. The
    /// field is the unrecognized name.
    #[error("invalid substitution type for stem macro: {subs}")]
    #[non_exhaustive]
    InvalidSubstitutionTypeForStemMacro {
        /// The unrecognized substitution name.
        subs: String,
    },

    /// A passthrough macro (`pass:`) named a substitution type that is not
    /// recognized. The field is the unrecognized name.
    #[error("invalid substitution type for passthrough macro: {subs}")]
    #[non_exhaustive]
    InvalidSubstitutionTypeForPassthroughMacro {
        /// The unrecognized substitution name.
        subs: String,
    },

    /// One or more unrecognized substitution names in a block's `subs`
    /// attribute. The names are joined with `", "`; any recognized names in
    /// the same list are still honored.
    #[error("invalid substitution type for block: {subs}")]
    #[non_exhaustive]
    InvalidSubstitutionTypeForBlock {
        /// The unrecognized names, joined with `", "`.
        subs: String,
    },

    /// A footnote reference (`footnote:id[]`) names an ID that was never
    /// defined by an earlier footnote.
    #[error("invalid footnote reference: {id}")]
    #[non_exhaustive]
    InvalidFootnoteReference {
        /// The footnote ID that was referenced.
        id: String,
    },

    /// The deprecated `footnoteref:[…]` macro was used outside compatibility
    /// mode. The footnote macro with a target should be used instead.
    #[error(
        "found deprecated footnoteref macro: {macro_text}; use footnote macro with target instead"
    )]
    #[non_exhaustive]
    DeprecatedFootnoterefMacro {
        /// The macro as written.
        macro_text: String,
    },

    /// An `include::` directive named a file that the configured include file
    /// handler could not resolve. The field is the target as written.
    #[error("include file not found: {target}")]
    #[non_exhaustive]
    IncludeFileNotFound {
        /// The target as written.
        target: String,
    },

    /// An `include::` directive named a file that exists but the configured
    /// include file handler could not read (for example a permission or other
    /// IO error). The field is the target as written. Asciidoctor distinguishes
    /// this from [`IncludeFileNotFound`](Self::IncludeFileNotFound), logging
    /// `include file not readable` rather than `include file not found`.
    #[error("include file not readable: {target}")]
    #[non_exhaustive]
    IncludeFileNotReadable {
        /// The target as written.
        target: String,
    },

    /// An `include::` directive named a file that the configured include file
    /// handler found and read but which is not valid UTF-8, and which the
    /// handler could not transcode (no `encoding` attribute, or one it does not
    /// support). The field is the target as written. Asciidoctor treats this as
    /// a fatal error (`invalid byte sequence in UTF-8`) that aborts the
    /// conversion; this crate favors recoverable warnings, so it drops the
    /// include and records this warning instead. This is distinct from
    /// [`NonUtf8IncludeEncoding`](Self::NonUtf8IncludeEncoding), which reports
    /// an unsupported `encoding` request for content the handler *did* return.
    #[error("include file not decodable (invalid byte sequence in UTF-8): {target}")]
    #[non_exhaustive]
    IncludeFileNotDecodable {
        /// The target as written.
        target: String,
    },

    /// An include directive's target referenced a missing attribute while
    /// `attribute-missing` was set to `warn`, so the directive was dropped
    /// without being resolved. The field is the directive as written.
    ///
    /// Under `drop-line`, or if the include is optional, the directive line is
    /// removed with no replacement text, and
    /// [`IncludeLineDroppedDueToMissingAttribute`] or
    /// [`OptionalIncludeDroppedDueToMissingAttribute`] is recorded instead.
    ///
    /// [`IncludeLineDroppedDueToMissingAttribute`]: Self::IncludeLineDroppedDueToMissingAttribute
    /// [`OptionalIncludeDroppedDueToMissingAttribute`]: Self::OptionalIncludeDroppedDueToMissingAttribute
    #[error("include dropped due to missing attribute: {directive}")]
    #[non_exhaustive]
    IncludeDroppedDueToMissingAttribute {
        /// The directive as written.
        directive: String,
    },

    /// An include directive was not expanded because the file containing it
    /// already sits at the maximum include depth (the `max-include-depth`
    /// attribute, possibly lowered by an enclosing include directive's `depth`
    /// attribute). The field is the relative maximum in effect — the number of
    /// levels that were permitted below the file that established the limit —
    /// matching the number Asciidoctor reports.
    #[error("maximum include depth of {limit} exceeded")]
    #[non_exhaustive]
    MaxIncludeDepthExceeded {
        /// The limit in effect.
        limit: usize,
    },

    /// An include directive was not expanded because the document had already
    /// resolved as many include directives as the `max-include-count`
    /// attribute (default 10000, API-only) permits. The budget is shared by
    /// the whole document, so it bounds the total number of calls to the
    /// include file handler, however the includes nest. Once it is reached, no
    /// further include directive is expanded and this warning is recorded only
    /// once, at the first directive that was refused. The field is the limit
    /// in effect.
    #[error("maximum include count of {limit} exceeded")]
    #[non_exhaustive]
    MaxIncludeCountExceeded {
        /// The limit in effect.
        limit: usize,
    },

    /// An include directive was not expanded because merging its content would
    /// have taken the total size of all included content past the
    /// `max-include-size` attribute (default 64 MiB, API-only). As with
    /// [`MaxIncludeCountExceeded`](Self::MaxIncludeCountExceeded), no further
    /// include directive is expanded once the limit is reached, and this
    /// warning is recorded only once. The field is the limit in bytes.
    #[error("maximum include size of {limit} bytes exceeded")]
    #[non_exhaustive]
    MaxIncludeSizeExceeded {
        /// The limit in effect, in bytes.
        limit: usize,
    },

    /// An AsciiDoc include directive was not expanded because the same target,
    /// with the same attribute list, is already being included further up the
    /// current include path, so expanding it would recurse until
    /// `max-include-depth` stopped it. The directive line is left in place.
    /// The field is the target as resolved against the including file.
    #[error("recursive include skipped: {target}")]
    #[non_exhaustive]
    RecursiveInclude {
        /// The target as written.
        target: String,
    },

    /// Block parsing reached the maximum nesting depth (the `max-block-nesting`
    /// attribute, default 32, API-only) before the innermost content was
    /// parsed, so the over-nested content was truncated rather than descended
    /// into. This bounds native recursion — a delimited block's body, a section
    /// body, a table cell, or a nested list each parse on a fresh call stack —
    /// so a crafted document cannot overflow the stack and abort the process.
    /// The field is the limit in effect.
    #[error("maximum block nesting depth of {limit} exceeded")]
    #[non_exhaustive]
    MaxBlockNestingExceeded {
        /// The limit in effect.
        limit: usize,
    },

    /// A passthrough body asked for the `macros` substitution, and so would be
    /// built again by its own nested build, while that many passthrough bodies
    /// were already being built one inside another. Each such build recurses
    /// on the native stack, and escaping the closing `]` (`pass:m[pass:m[x\]]`)
    /// lets a crafted document nest them without bound, so past this depth the
    /// body is substituted with every step it asked for *except* `macros` (so
    /// no passthrough inside it is extracted) instead of being descended into.
    /// The field is the limit in effect.
    #[error("maximum passthrough nesting depth of {limit} exceeded")]
    #[non_exhaustive]
    MaxPassthroughNestingExceeded {
        /// The limit in effect.
        limit: usize,
    },

    /// An attribute reference was left unexpanded because splicing its value
    /// in would have taken the total size of all attribute values spliced into
    /// the document past the `max-attribute-expansion-size` attribute (default
    /// 64 MiB, API-only). `max-attribute-value-size` caps each value, but not
    /// how often it is referenced, so without this a document of many
    /// references to one large attribute amplifies its input linearly without
    /// bound. Once the limit is reached, that reference and every later one
    /// stays as literal text (`{name}`), and this warning is recorded only
    /// once, at the first reference that was refused. The field is the limit
    /// in bytes.
    #[error("maximum attribute expansion size of {limit} bytes exceeded")]
    #[non_exhaustive]
    MaxAttributeExpansionExceeded {
        /// The limit in effect, in bytes.
        limit: usize,
    },

    /// An `indent` or `tabsize` attribute named a width larger than the parser
    /// allows. This covers an include directive's `indent` attribute, a
    /// verbatim block's `indent` attribute (or, for a source block, the
    /// `source-indent` document attribute), and the `tabsize` attribute applied
    /// to included content or to a verbatim block. A verbatim block is either a
    /// delimited one or a paragraph styled `literal`, `listing`, or `source`;
    /// for such a paragraph the warning is reported on its first line. The
    /// value was clamped to
    /// that maximum so a crafted document cannot force a runaway allocation
    /// (each indented line, or each expanded tab, would otherwise allocate that
    /// many spaces). The first field is the attribute name (`indent` or
    /// `tabsize`); the second is the maximum that was used instead. This is a
    /// safety limit with no counterpart in Ruby Asciidoctor, which honors any
    /// width.
    #[error("{attribute} value exceeds the maximum of {maximum}; using {maximum}")]
    #[non_exhaustive]
    IndentWidthClamped {
        /// The attribute name (`indent` or `tabsize`).
        attribute: String,

        /// The maximum width that was used instead.
        maximum: usize,
    },

    /// An include directive specified an `encoding` attribute whose value is
    /// not UTF-8. The parser only handles UTF-8 content, so the requested
    /// encoding cannot be honored.
    #[error("include encoding is not supported (only UTF-8 is supported): {encoding}")]
    #[non_exhaustive]
    NonUtf8IncludeEncoding {
        /// The requested encoding.
        encoding: String,
    },

    /// A conditional preprocessor directive (`ifdef`, `ifndef`, `ifeval`, or
    /// `endif`) is malformed. The first field is the specific reason (e.g.
    /// `missing target`, `target not permitted`, `missing expression`, `invalid
    /// expression`, `text not permitted`); the second is the offending
    /// directive as written.
    #[error("malformed preprocessor directive - {reason}: {directive}")]
    #[non_exhaustive]
    MalformedConditionalDirective {
        /// The specific reason the directive is malformed.
        reason: String,

        /// The offending directive as written.
        directive: String,
    },

    /// An `endif` preprocessor directive was found with no matching open
    /// conditional. The field is the offending directive as written.
    #[error("unmatched preprocessor directive: {directive}")]
    #[non_exhaustive]
    UnmatchedConditionalDirective {
        /// The offending directive as written.
        directive: String,
    },

    /// An `endif` preprocessor directive names a different target than the
    /// conditional it would close. The field is the offending directive as
    /// written.
    #[error("mismatched preprocessor directive: {directive}")]
    #[non_exhaustive]
    MismatchedConditionalDirective {
        /// The offending directive as written.
        directive: String,
    },

    /// A conditional preprocessor directive (`ifdef`, `ifndef`, or `ifeval`)
    /// was opened but never closed by a matching `endif`. The field is the
    /// opening directive as written.
    #[error("detected unterminated preprocessor conditional directive: {directive}")]
    #[non_exhaustive]
    UnterminatedConditionalDirective {
        /// The offending directive as written.
        directive: String,
    },

    /// One or more tags named by an include directive's `tag` / `tags`
    /// attribute were never found in the include file. The field is the
    /// pre-formatted, pluralized subject — `tag '<name>'` for a single missing
    /// tag, or `tags '<name>, <name>'` (comma-joined, in the order specified)
    /// for several.
    #[error("{tags} not found in include file")]
    #[non_exhaustive]
    IncludeTagNotFound {
        /// The pre-formatted, pluralized subject naming the missing tag(s).
        tags: String,
    },

    /// A tagged region in an include file was opened by a `tag::` directive but
    /// never closed. The field is the unclosed tag name.
    #[error("detected unclosed tag in include file: {tag}")]
    #[non_exhaustive]
    IncludeTagUnclosed {
        /// The unclosed tag name.
        tag: String,
    },

    /// An `end::` tag directive in an include file names a different tag than
    /// the region currently open. The first field is the expected (open) tag,
    /// the second is the tag actually found.
    #[error("mismatched end tag in include file (expected {expected} but found {found})")]
    #[non_exhaustive]
    IncludeTagMismatchedEnd {
        /// The tag of the region currently open.
        expected: String,

        /// The tag the `end::` directive names.
        found: String,
    },

    /// An `end::` tag directive in an include file was found with no
    /// corresponding open region. The field is the unexpected tag name.
    #[error("unexpected end tag in include file: {tag}")]
    #[non_exhaustive]
    IncludeTagUnexpectedEnd {
        /// The unexpected tag name.
        tag: String,
    },

    /// An `[abstract]` block was found as a direct child of a document without
    /// a doctitle when the doctype is `book`. Asciidoctor excludes such a
    /// block's content from the converted output.
    #[error(
        "abstract block cannot be used in a document without a doctitle when doctype is book. Excluding block content."
    )]
    AbstractBlockInBookWithoutDoctitle,

    /// A cross-reference (`<<id>>` or `xref:id[…]`) named a target that the
    /// resolution pass could not resolve. The reference still renders as the
    /// unresolved fallback link (`<a href="#id">[id]</a>`). The field is the
    /// target exactly as written in the source.
    ///
    /// Asciidoctor reports this only in verbose (pedantic) mode, since a
    /// reference to an anchor that is not stored in the parse tree can be a
    /// false positive.
    #[error("possible invalid reference: {target}")]
    #[non_exhaustive]
    PossibleInvalidReference {
        /// The target as written.
        target: String,
    },

    /// An explicit `link:` macro named a target whose URI scheme can execute
    /// script (`javascript:`, `data:`, or `vbscript:`). The macro is not turned
    /// into a link; it is left as literal source text instead. The field is the
    /// target exactly as written. This is a security measure with no
    /// counterpart in Ruby Asciidoctor.
    #[error("rejected link with potentially unsafe scheme (rendered as text): {target}")]
    #[non_exhaustive]
    UnsafeLinkSchemeRejected {
        /// The target as written.
        target: String,
    },

    /// A block declared a style (the first positional attribute, e.g. `[foo]`)
    /// that this parser does not recognize for the block's context, and which
    /// no built-in masquerade accepts. The style is retained on the block but
    /// otherwise ignored: the block keeps the default context implied by its
    /// syntax (for example, `[foo]` over a `--` delimiter stays an open block).
    ///
    /// The first field is the block's context (for example `open` or
    /// `paragraph`); the second is the unrecognized style as the author wrote
    /// it. This is a [`WarningSeverity::Debug`] diagnostic — Asciidoctor logs
    /// the equivalent message (`unknown style for <context> block: <style>`)
    /// only below its default `WARN` threshold — so a host suppresses it by
    /// default.
    #[error("unknown style for {context} block: {style}")]
    #[non_exhaustive]
    UnknownBlockStyle {
        /// The block's context (for example `open` or `paragraph`).
        context: String,

        /// The unrecognized style as the author wrote it.
        style: String,
    },

    /// A line where a block can start has the form of a block macro
    /// (`name::target[…]`), but its name is not one this parser recognizes, or
    /// is not usable with that target (`image::[]` or `toc::target[]`). The
    /// line is parsed as if it were not a block macro, so it usually becomes a
    /// paragraph. The field is the macro name.
    ///
    /// This is a [`WarningSeverity::Debug`] diagnostic, as in Asciidoctor. It
    /// can point out a misspelled name, or a document that expects an
    /// extension.
    #[error("unknown name for block macro: {name}")]
    #[non_exhaustive]
    UnknownBlockMacro {
        /// The macro name as written.
        name: String,
    },

    /// An `include::` directive marked `opts=optional` named a file that the
    /// configured include file handler could not find, so the directive line
    /// was dropped. The field is the target after attribute substitution.
    ///
    /// This is a [`WarningSeverity::Info`] diagnostic, as in Asciidoctor. An
    /// include that is not optional records
    /// [`IncludeFileNotFound`](Self::IncludeFileNotFound).
    #[error("optional include dropped because include file not found: {target}")]
    #[non_exhaustive]
    OptionalIncludeFileNotFound {
        /// The target after attribute substitution.
        target: String,
    },

    /// An `include::` directive marked `opts=optional` named a file that exists
    /// but could not be read, so the directive line was dropped. The field is
    /// the target after attribute substitution.
    ///
    /// This is a [`WarningSeverity::Info`] diagnostic. An include that is not
    /// optional records
    /// [`IncludeFileNotReadable`](Self::IncludeFileNotReadable).
    #[error("optional include dropped because include file not readable: {target}")]
    #[non_exhaustive]
    OptionalIncludeFileNotReadable {
        /// The target after attribute substitution.
        target: String,
    },

    /// An `include::` directive marked `opts=optional` named a file that is not
    /// valid UTF-8 and could not be transcoded, so the directive line was
    /// dropped. The field is the target after attribute substitution.
    ///
    /// This is a [`WarningSeverity::Info`] diagnostic. An include that is not
    /// optional records
    /// [`IncludeFileNotDecodable`](Self::IncludeFileNotDecodable).
    #[error(
        "optional include dropped because include file not decodable (invalid byte sequence in UTF-8): {target}"
    )]
    #[non_exhaustive]
    OptionalIncludeFileNotDecodable {
        /// The target after attribute substitution.
        target: String,
    },

    /// An `include::` directive's target referenced a missing attribute while
    /// `attribute-missing` was set to `drop-line`, so the directive line was
    /// dropped. The field is the directive as written.
    ///
    /// This is a [`WarningSeverity::Info`] diagnostic, as in Asciidoctor,
    /// because the document asked for such lines to be dropped. Its message is
    /// that of [`IncludeDroppedDueToMissingAttribute`], which is recorded under
    /// `attribute-missing=warn`.
    ///
    /// [`IncludeDroppedDueToMissingAttribute`]: Self::IncludeDroppedDueToMissingAttribute
    #[error("include dropped due to missing attribute: {directive}")]
    #[non_exhaustive]
    IncludeLineDroppedDueToMissingAttribute {
        /// The directive as written.
        directive: String,
    },

    /// The target of an `include::` directive marked `opts=optional` referenced
    /// a missing attribute while `attribute-missing` was set to `warn`, so the
    /// directive line was dropped. The field is the directive as written.
    ///
    /// This is a [`WarningSeverity::Info`] diagnostic, as in Asciidoctor. An
    /// include that is not optional records
    /// [`IncludeDroppedDueToMissingAttribute`].
    ///
    /// [`IncludeDroppedDueToMissingAttribute`]: Self::IncludeDroppedDueToMissingAttribute
    #[error("optional include dropped due to missing attribute: {directive}")]
    #[non_exhaustive]
    OptionalIncludeDroppedDueToMissingAttribute {
        /// The directive as written.
        directive: String,
    },
}

impl WarningKind {
    /// The intrinsic [`WarningSeverity`] of this warning type.
    ///
    /// Almost every type is [`WarningSeverity::Warning`]; the exceptions are
    /// low-severity diagnostics (such as [`UnknownBlockStyle`]) that a host
    /// suppresses by default. Each constructed [`Warning`] is stamped with this
    /// value in its [`severity`](Warning::severity) field, so reading that
    /// field is usually more convenient; this accessor exists for when a
    /// host holds a bare [`WarningKind`].
    ///
    /// ```
    /// use asciidoc_parser::warnings::{WarningKind, WarningSeverity};
    ///
    /// assert_eq!(
    ///     WarningKind::AttributeValueMissingTerminatingQuote.severity(),
    ///     WarningSeverity::Warning,
    /// );
    /// ```
    ///
    /// [`UnknownBlockStyle`]: Self::UnknownBlockStyle
    pub fn severity(&self) -> WarningSeverity {
        match self {
            WarningKind::UnknownBlockStyle { .. } | WarningKind::UnknownBlockMacro { .. } => {
                WarningSeverity::Debug
            }

            WarningKind::OptionalIncludeFileNotFound { .. }
            | WarningKind::OptionalIncludeFileNotReadable { .. }
            | WarningKind::OptionalIncludeFileNotDecodable { .. }
            | WarningKind::IncludeLineDroppedDueToMissingAttribute { .. }
            | WarningKind::OptionalIncludeDroppedDueToMissingAttribute { .. } => {
                WarningSeverity::Info
            }

            _ => WarningSeverity::Warning,
        }
    }
}

impl std::fmt::Debug for WarningKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            WarningKind::AttributeValueMissingTerminatingQuote => {
                write!(f, "WarningKind::AttributeValueMissingTerminatingQuote")
            }

            WarningKind::DocumentHeaderNotTerminated => {
                write!(f, "WarningKind::DocumentHeaderNotTerminated")
            }

            WarningKind::NoInlineDoctypeCandidate => {
                write!(f, "WarningKind::NoInlineDoctypeCandidate")
            }

            WarningKind::EmptyShorthandName => write!(f, "WarningKind::EmptyShorthandName"),
            WarningKind::MultipleShorthandIds => write!(f, "WarningKind::MultipleShorthandIds"),
            WarningKind::InvalidMacroName => write!(f, "WarningKind::InvalidMacroName"),

            WarningKind::MediaMacroMissingTarget => {
                write!(f, "WarningKind::MediaMacroMissingTarget")
            }

            WarningKind::MacroMissingAttributeList => {
                write!(f, "WarningKind::MacroMissingAttributeList")
            }

            WarningKind::MacroMissingSeparator => {
                write!(f, "WarningKind::MacroMissingSeparator")
            }

            WarningKind::MissingCommaAfterQuotedAttributeValue => {
                write!(f, "WarningKind::MissingCommaAfterQuotedAttributeValue")
            }

            WarningKind::UnterminatedDelimitedBlock => {
                write!(f, "WarningKind::UnterminatedDelimitedBlock")
            }

            WarningKind::MissingBlockAfterTitleOrAttributeList => {
                write!(f, "WarningKind::MissingBlockAfterTitleOrAttributeList")
            }

            WarningKind::EmptyBlockAnchorName => write!(f, "WarningKind::EmptyBlockAnchorName"),
            WarningKind::InvalidBlockAnchorName => write!(f, "WarningKind::InvalidBlockAnchorName"),

            WarningKind::AttributeValueIsLocked { name } => f
                .debug_struct("WarningKind::AttributeValueIsLocked")
                .field("name", name)
                .finish(),

            WarningKind::DuplicateId { id } => f
                .debug_struct("WarningKind::DuplicateId")
                .field("id", id)
                .finish(),

            WarningKind::Level0SectionHeadingNotSupported => {
                write!(f, "WarningKind::Level0SectionHeadingNotSupported")
            }

            WarningKind::SectionHeadingLevelSkipped { expected, found } => f
                .debug_struct("WarningKind::SectionHeadingLevelSkipped")
                .field("expected", expected)
                .field("found", found)
                .finish(),

            WarningKind::SectionHeadingLevelExceedsMaximum { level } => f
                .debug_struct("WarningKind::SectionHeadingLevelExceedsMaximum")
                .field("level", level)
                .finish(),

            WarningKind::SectionHeadingLevelOutOfRange { level, clamped } => f
                .debug_struct("WarningKind::SectionHeadingLevelOutOfRange")
                .field("level", level)
                .field("clamped", clamped)
                .finish(),

            WarningKind::LeveloffsetExcludesAllHeadingLevels { offset } => f
                .debug_struct("WarningKind::LeveloffsetExcludesAllHeadingLevels")
                .field("offset", offset)
                .finish(),

            WarningKind::SpecialSectionCannotHaveNestedSections { style } => f
                .debug_struct("WarningKind::SpecialSectionCannotHaveNestedSections")
                .field("style", style)
                .finish(),

            WarningKind::ListItemOutOfSequence { expected, actual } => f
                .debug_struct("WarningKind::ListItemOutOfSequence")
                .field("expected", expected)
                .field("actual", actual)
                .finish(),

            WarningKind::NoCalloutFound { number } => f
                .debug_struct("WarningKind::NoCalloutFound")
                .field("number", number)
                .finish(),

            WarningKind::CalloutListItemOutOfSequence { expected, actual } => f
                .debug_struct("WarningKind::CalloutListItemOutOfSequence")
                .field("expected", expected)
                .field("actual", actual)
                .finish(),

            WarningKind::TableCellExceedsColumnCount => {
                write!(f, "WarningKind::TableCellExceedsColumnCount")
            }

            WarningKind::TableCsvDataHasUnclosedQuote => {
                write!(f, "WarningKind::TableCsvDataHasUnclosedQuote")
            }

            WarningKind::TableMissingLeadingSeparator => {
                write!(f, "WarningKind::TableMissingLeadingSeparator")
            }

            WarningKind::TableIncompleteRowAtEndOfTable => {
                write!(f, "WarningKind::TableIncompleteRowAtEndOfTable")
            }

            WarningKind::IllegalTableFormat { format } => f
                .debug_struct("WarningKind::IllegalTableFormat")
                .field("format", format)
                .finish(),

            WarningKind::TableColumnWidthExceedsMaximum { total } => f
                .debug_struct("WarningKind::TableColumnWidthExceedsMaximum")
                .field("total", total)
                .finish(),

            WarningKind::TableColumnCountClamped { limit } => f
                .debug_struct("WarningKind::TableColumnCountClamped")
                .field("limit", limit)
                .finish(),

            WarningKind::SkippingReferenceToMissingAttribute { name } => f
                .debug_struct("WarningKind::SkippingReferenceToMissingAttribute")
                .field("name", name)
                .finish(),

            WarningKind::InvalidSubstitutionTypeForStemMacro { subs } => f
                .debug_struct("WarningKind::InvalidSubstitutionTypeForStemMacro")
                .field("subs", subs)
                .finish(),

            WarningKind::InvalidSubstitutionTypeForPassthroughMacro { subs } => f
                .debug_struct("WarningKind::InvalidSubstitutionTypeForPassthroughMacro")
                .field("subs", subs)
                .finish(),

            WarningKind::InvalidSubstitutionTypeForBlock { subs } => f
                .debug_struct("WarningKind::InvalidSubstitutionTypeForBlock")
                .field("subs", subs)
                .finish(),

            WarningKind::InvalidFootnoteReference { id } => f
                .debug_struct("WarningKind::InvalidFootnoteReference")
                .field("id", id)
                .finish(),

            WarningKind::DeprecatedFootnoterefMacro { macro_text } => f
                .debug_struct("WarningKind::DeprecatedFootnoterefMacro")
                .field("macro_text", macro_text)
                .finish(),

            WarningKind::IncludeFileNotFound { target } => f
                .debug_struct("WarningKind::IncludeFileNotFound")
                .field("target", target)
                .finish(),

            WarningKind::IncludeFileNotReadable { target } => f
                .debug_struct("WarningKind::IncludeFileNotReadable")
                .field("target", target)
                .finish(),

            WarningKind::IncludeFileNotDecodable { target } => f
                .debug_struct("WarningKind::IncludeFileNotDecodable")
                .field("target", target)
                .finish(),

            WarningKind::IncludeDroppedDueToMissingAttribute { directive } => f
                .debug_struct("WarningKind::IncludeDroppedDueToMissingAttribute")
                .field("directive", directive)
                .finish(),

            WarningKind::MaxIncludeDepthExceeded { limit } => f
                .debug_struct("WarningKind::MaxIncludeDepthExceeded")
                .field("limit", limit)
                .finish(),

            WarningKind::MaxIncludeCountExceeded { limit } => f
                .debug_struct("WarningKind::MaxIncludeCountExceeded")
                .field("limit", limit)
                .finish(),

            WarningKind::MaxIncludeSizeExceeded { limit } => f
                .debug_struct("WarningKind::MaxIncludeSizeExceeded")
                .field("limit", limit)
                .finish(),

            WarningKind::RecursiveInclude { target } => f
                .debug_struct("WarningKind::RecursiveInclude")
                .field("target", target)
                .finish(),

            WarningKind::MaxBlockNestingExceeded { limit } => f
                .debug_struct("WarningKind::MaxBlockNestingExceeded")
                .field("limit", limit)
                .finish(),

            WarningKind::MaxPassthroughNestingExceeded { limit } => f
                .debug_struct("WarningKind::MaxPassthroughNestingExceeded")
                .field("limit", limit)
                .finish(),

            WarningKind::MaxAttributeExpansionExceeded { limit } => f
                .debug_struct("WarningKind::MaxAttributeExpansionExceeded")
                .field("limit", limit)
                .finish(),

            WarningKind::IndentWidthClamped { attribute, maximum } => f
                .debug_struct("WarningKind::IndentWidthClamped")
                .field("attribute", attribute)
                .field("maximum", maximum)
                .finish(),

            WarningKind::NonUtf8IncludeEncoding { encoding } => f
                .debug_struct("WarningKind::NonUtf8IncludeEncoding")
                .field("encoding", encoding)
                .finish(),

            WarningKind::MalformedConditionalDirective { reason, directive } => f
                .debug_struct("WarningKind::MalformedConditionalDirective")
                .field("reason", reason)
                .field("directive", directive)
                .finish(),

            WarningKind::UnmatchedConditionalDirective { directive } => f
                .debug_struct("WarningKind::UnmatchedConditionalDirective")
                .field("directive", directive)
                .finish(),

            WarningKind::MismatchedConditionalDirective { directive } => f
                .debug_struct("WarningKind::MismatchedConditionalDirective")
                .field("directive", directive)
                .finish(),

            WarningKind::UnterminatedConditionalDirective { directive } => f
                .debug_struct("WarningKind::UnterminatedConditionalDirective")
                .field("directive", directive)
                .finish(),

            WarningKind::IncludeTagNotFound { tags } => f
                .debug_struct("WarningKind::IncludeTagNotFound")
                .field("tags", tags)
                .finish(),

            WarningKind::IncludeTagUnclosed { tag } => f
                .debug_struct("WarningKind::IncludeTagUnclosed")
                .field("tag", tag)
                .finish(),

            WarningKind::IncludeTagMismatchedEnd { expected, found } => f
                .debug_struct("WarningKind::IncludeTagMismatchedEnd")
                .field("expected", expected)
                .field("found", found)
                .finish(),

            WarningKind::IncludeTagUnexpectedEnd { tag } => f
                .debug_struct("WarningKind::IncludeTagUnexpectedEnd")
                .field("tag", tag)
                .finish(),

            WarningKind::AbstractBlockInBookWithoutDoctitle => {
                write!(f, "WarningKind::AbstractBlockInBookWithoutDoctitle")
            }

            WarningKind::PossibleInvalidReference { target } => f
                .debug_struct("WarningKind::PossibleInvalidReference")
                .field("target", target)
                .finish(),

            WarningKind::UnsafeLinkSchemeRejected { target } => f
                .debug_struct("WarningKind::UnsafeLinkSchemeRejected")
                .field("target", target)
                .finish(),

            WarningKind::UnknownBlockStyle { context, style } => f
                .debug_struct("WarningKind::UnknownBlockStyle")
                .field("context", context)
                .field("style", style)
                .finish(),

            WarningKind::UnknownBlockMacro { name } => f
                .debug_struct("WarningKind::UnknownBlockMacro")
                .field("name", name)
                .finish(),

            WarningKind::OptionalIncludeFileNotFound { target } => f
                .debug_struct("WarningKind::OptionalIncludeFileNotFound")
                .field("target", target)
                .finish(),

            WarningKind::OptionalIncludeFileNotReadable { target } => f
                .debug_struct("WarningKind::OptionalIncludeFileNotReadable")
                .field("target", target)
                .finish(),

            WarningKind::OptionalIncludeFileNotDecodable { target } => f
                .debug_struct("WarningKind::OptionalIncludeFileNotDecodable")
                .field("target", target)
                .finish(),

            WarningKind::IncludeLineDroppedDueToMissingAttribute { directive } => f
                .debug_struct("WarningKind::IncludeLineDroppedDueToMissingAttribute")
                .field("directive", directive)
                .finish(),

            WarningKind::OptionalIncludeDroppedDueToMissingAttribute { directive } => f
                .debug_struct("WarningKind::OptionalIncludeDroppedDueToMissingAttribute")
                .field("directive", directive)
                .finish(),
        }
    }
}

/// Return type used to signal one or more possible parse error.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct MatchAndWarnings<'src, T> {
    /// Matched item. Typically either `MatchedItem<X>` or
    /// `Option<MatchedItem<X>>`.
    pub(crate) item: T,

    /// Possible parse errors.
    pub(crate) warnings: Vec<Warning<'src>>,
}

impl<T> MatchAndWarnings<'_, T> {
    #[cfg(test)]
    #[inline(always)]
    #[track_caller]
    #[allow(clippy::panic)] // since not actually in production code
    pub(crate) fn unwrap_if_no_warnings(self) -> T {
        if self.warnings.is_empty() {
            self.item
        } else {
            panic!(
                "expected self.warnings to be empty\n\nfound warnings = {warnings:#?}\n",
                warnings = self.warnings
            );
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    mod warning {
        use crate::warnings::{Warning, WarningKind};

        #[test]
        fn impl_clone() {
            // Silly test to mark the #[derive(...)] line as covered.
            let w1 = Warning::new(
                crate::Span::new("abc"),
                WarningKind::AttributeValueMissingTerminatingQuote,
            );

            let w2 = w1.clone();
            assert_eq!(w1, w2);
        }

        mod impl_display {
            use crate::{
                Parser,
                parser::SourceLine,
                warnings::{Warning, WarningKind},
            };

            #[test]
            fn from_location() {
                let doc =
                    Parser::default().parse("Some text.\n\nimage::bar[alt=Sunset,height=\"400]\n");
                let warning = doc.warnings().next().unwrap();

                assert_eq!(
                    warning.to_string(),
                    "line 3, column 12: an attribute value is missing its terminating quote"
                );
            }

            #[test]
            fn from_location_first_line() {
                let warning = Warning::new(
                    crate::Span::new("abc"),
                    WarningKind::AttributeValueMissingTerminatingQuote,
                );

                assert_eq!(
                    warning.to_string(),
                    "line 1, column 1: an attribute value is missing its terminating quote"
                );
            }

            #[test]
            fn from_origin_with_file() {
                let warning = Warning::with_origin(
                    crate::Span::new("abc"),
                    WarningKind::AttributeValueMissingTerminatingQuote,
                    Some(SourceLine::new_included(Some("cell.adoc".to_owned()), 4)),
                );

                assert_eq!(
                    warning.to_string(),
                    "cell.adoc: line 4: an attribute value is missing its terminating quote"
                );
            }

            #[test]
            fn from_origin_without_file() {
                let warning = Warning::with_origin(
                    crate::Span::new("abc"),
                    WarningKind::AttributeValueMissingTerminatingQuote,
                    Some(SourceLine::new(None, 9)),
                );

                assert_eq!(
                    warning.to_string(),
                    "line 9: an attribute value is missing its terminating quote"
                );
            }
        }
    }

    mod warning_type {
        mod impl_debug {
            use crate::warnings::WarningKind;

            #[test]
            fn attribute_value_missing_terminating_quote() {
                let warning = WarningKind::AttributeValueMissingTerminatingQuote;
                let debug_output = format!("{:?}", warning);
                assert_eq!(
                    debug_output,
                    "WarningKind::AttributeValueMissingTerminatingQuote"
                );
            }

            #[test]
            fn document_header_not_terminated() {
                let warning = WarningKind::DocumentHeaderNotTerminated;
                let debug_output = format!("{:?}", warning);
                assert_eq!(debug_output, "WarningKind::DocumentHeaderNotTerminated");
            }

            #[test]
            fn no_inline_doctype_candidate() {
                let warning = WarningKind::NoInlineDoctypeCandidate;
                let debug_output = format!("{:?}", warning);
                assert_eq!(debug_output, "WarningKind::NoInlineDoctypeCandidate");
            }

            #[test]
            fn empty_shorthand_name() {
                let warning = WarningKind::EmptyShorthandName;
                let debug_output = format!("{:?}", warning);
                assert_eq!(debug_output, "WarningKind::EmptyShorthandName");
            }

            #[test]
            fn multiple_shorthand_ids() {
                let warning = WarningKind::MultipleShorthandIds;
                let debug_output = format!("{:?}", warning);
                assert_eq!(debug_output, "WarningKind::MultipleShorthandIds");
            }

            #[test]
            fn invalid_macro_name() {
                let warning = WarningKind::InvalidMacroName;
                let debug_output = format!("{:?}", warning);
                assert_eq!(debug_output, "WarningKind::InvalidMacroName");
            }

            #[test]
            fn media_macro_missing_target() {
                let warning = WarningKind::MediaMacroMissingTarget;
                let debug_output = format!("{:?}", warning);
                assert_eq!(debug_output, "WarningKind::MediaMacroMissingTarget");
            }

            #[test]
            fn macro_missing_attribute_list() {
                let warning = WarningKind::MacroMissingAttributeList;
                let debug_output = format!("{:?}", warning);
                assert_eq!(debug_output, "WarningKind::MacroMissingAttributeList");
            }

            #[test]
            fn macro_missing_separator() {
                let warning = WarningKind::MacroMissingSeparator;
                let debug_output = format!("{:?}", warning);
                assert_eq!(debug_output, "WarningKind::MacroMissingSeparator");
            }

            #[test]
            fn missing_comma_after_quoted_attribute_value() {
                let warning = WarningKind::MissingCommaAfterQuotedAttributeValue;
                let debug_output = format!("{:?}", warning);
                assert_eq!(
                    debug_output,
                    "WarningKind::MissingCommaAfterQuotedAttributeValue"
                );
            }

            #[test]
            fn unterminated_delimited_block() {
                let warning = WarningKind::UnterminatedDelimitedBlock;
                let debug_output = format!("{:?}", warning);
                assert_eq!(debug_output, "WarningKind::UnterminatedDelimitedBlock");
            }

            #[test]
            fn missing_block_after_title_or_attribute_list() {
                let warning = WarningKind::MissingBlockAfterTitleOrAttributeList;
                let debug_output = format!("{:?}", warning);
                assert_eq!(
                    debug_output,
                    "WarningKind::MissingBlockAfterTitleOrAttributeList"
                );
            }

            #[test]
            fn empty_block_anchor_name() {
                let warning = WarningKind::EmptyBlockAnchorName;
                let debug_output = format!("{:?}", warning);
                assert_eq!(debug_output, "WarningKind::EmptyBlockAnchorName");
            }

            #[test]
            fn invalid_block_anchor_name() {
                let warning = WarningKind::InvalidBlockAnchorName;
                let debug_output = format!("{:?}", warning);
                assert_eq!(debug_output, "WarningKind::InvalidBlockAnchorName");
            }

            #[test]
            fn attribute_value_is_locked_simple_string() {
                let warning = WarningKind::AttributeValueIsLocked {
                    name: "test-attribute".to_string(),
                };
                let debug_output = format!("{:?}", warning);
                assert_eq!(
                    debug_output,
                    "WarningKind::AttributeValueIsLocked { name: \"test-attribute\" }"
                );
            }

            #[test]
            fn attribute_value_is_locked_empty_string() {
                let warning = WarningKind::AttributeValueIsLocked {
                    name: "".to_string(),
                };
                let debug_output = format!("{:?}", warning);
                assert_eq!(
                    debug_output,
                    "WarningKind::AttributeValueIsLocked { name: \"\" }"
                );
            }

            #[test]
            fn attribute_value_is_locked_string_with_special_chars() {
                let warning = WarningKind::AttributeValueIsLocked {
                    name: "attr-with-special!@#$%^&*()".to_string(),
                };
                let debug_output = format!("{:?}", warning);
                assert_eq!(
                    debug_output,
                    "WarningKind::AttributeValueIsLocked { name: \"attr-with-special!@#$%^&*()\" }"
                );
            }

            #[test]
            fn attribute_value_is_locked_string_with_quotes() {
                let warning = WarningKind::AttributeValueIsLocked {
                    name: "attr\"with'quotes".to_string(),
                };
                let debug_output = format!("{:?}", warning);
                assert_eq!(
                    debug_output,
                    "WarningKind::AttributeValueIsLocked { name: \"attr\\\"with'quotes\" }"
                );
            }

            #[test]
            fn attribute_value_is_locked_string_with_newlines() {
                let warning = WarningKind::AttributeValueIsLocked {
                    name: "attr\nwith\nnewlines".to_string(),
                };
                let debug_output = format!("{:?}", warning);
                assert_eq!(
                    debug_output,
                    "WarningKind::AttributeValueIsLocked { name: \"attr\\nwith\\nnewlines\" }"
                );
            }

            #[test]
            fn duplicate_id() {
                let warning = WarningKind::DuplicateId {
                    id: "foo".to_owned(),
                };
                let debug_output = format!("{:?}", warning);
                assert_eq!(debug_output, "WarningKind::DuplicateId { id: \"foo\" }");
            }

            #[test]
            fn level0_section_heading_not_supported() {
                let warning = WarningKind::Level0SectionHeadingNotSupported;
                let debug_output = format!("{:?}", warning);
                assert_eq!(
                    debug_output,
                    "WarningKind::Level0SectionHeadingNotSupported"
                );
            }

            #[test]
            fn section_heading_level_skipped() {
                let warning = WarningKind::SectionHeadingLevelSkipped {
                    expected: 2,
                    found: 4,
                };
                let debug_output = format!("{:?}", warning);
                assert_eq!(
                    debug_output,
                    "WarningKind::SectionHeadingLevelSkipped { expected: 2, found: 4 }"
                );
            }

            #[test]
            fn section_heading_level_exceeds_maximum() {
                let warning = WarningKind::SectionHeadingLevelExceedsMaximum { level: 6 };
                let debug_output = format!("{:?}", warning);
                assert_eq!(
                    debug_output,
                    "WarningKind::SectionHeadingLevelExceedsMaximum { level: 6 }"
                );
            }

            #[test]
            fn section_heading_level_out_of_range() {
                let warning = WarningKind::SectionHeadingLevelOutOfRange {
                    level: -3,
                    clamped: 1,
                };
                let debug_output = format!("{:?}", warning);
                assert_eq!(
                    debug_output,
                    "WarningKind::SectionHeadingLevelOutOfRange { level: -3, clamped: 1 }"
                );
            }

            #[test]
            fn leveloffset_excludes_all_heading_levels() {
                let warning =
                    WarningKind::LeveloffsetExcludesAllHeadingLevels { offset: 2147483647 };
                let debug_output = format!("{:?}", warning);
                assert_eq!(
                    debug_output,
                    "WarningKind::LeveloffsetExcludesAllHeadingLevels { offset: 2147483647 }"
                );
            }

            #[test]
            fn special_section_cannot_have_nested_sections() {
                let warning = WarningKind::SpecialSectionCannotHaveNestedSections {
                    style: "glossary".to_string(),
                };
                let debug_output = format!("{:?}", warning);
                assert_eq!(
                    debug_output,
                    "WarningKind::SpecialSectionCannotHaveNestedSections { style: \"glossary\" }"
                );
            }

            #[test]
            fn list_item_out_of_sequence() {
                let warning = WarningKind::ListItemOutOfSequence {
                    expected: "y".to_string(),
                    actual: "z".to_string(),
                };
                let debug_output = format!("{:?}", warning);
                assert_eq!(
                    debug_output,
                    "WarningKind::ListItemOutOfSequence { expected: \"y\", actual: \"z\" }"
                );
            }

            #[test]
            fn no_callout_found() {
                let warning = WarningKind::NoCalloutFound { number: 2 };
                let debug_output = format!("{:?}", warning);
                assert_eq!(debug_output, "WarningKind::NoCalloutFound { number: 2 }");
            }

            #[test]
            fn callout_list_item_out_of_sequence() {
                let warning = WarningKind::CalloutListItemOutOfSequence {
                    expected: 2,
                    actual: 3,
                };
                let debug_output = format!("{:?}", warning);
                assert_eq!(
                    debug_output,
                    "WarningKind::CalloutListItemOutOfSequence { expected: 2, actual: 3 }"
                );
            }

            #[test]
            fn table_cell_exceeds_column_count() {
                let warning = WarningKind::TableCellExceedsColumnCount;
                let debug_output = format!("{:?}", warning);
                assert_eq!(debug_output, "WarningKind::TableCellExceedsColumnCount");
            }

            #[test]
            fn table_csv_data_has_unclosed_quote() {
                let warning = WarningKind::TableCsvDataHasUnclosedQuote;
                let debug_output = format!("{:?}", warning);
                assert_eq!(debug_output, "WarningKind::TableCsvDataHasUnclosedQuote");
            }

            #[test]
            fn table_missing_leading_separator() {
                let warning = WarningKind::TableMissingLeadingSeparator;
                let debug_output = format!("{:?}", warning);
                assert_eq!(debug_output, "WarningKind::TableMissingLeadingSeparator");
            }

            #[test]
            fn table_incomplete_row_at_end_of_table() {
                let warning = WarningKind::TableIncompleteRowAtEndOfTable;
                let debug_output = format!("{:?}", warning);
                assert_eq!(debug_output, "WarningKind::TableIncompleteRowAtEndOfTable");
            }

            #[test]
            fn illegal_table_format() {
                let warning = WarningKind::IllegalTableFormat {
                    format: "xyz".to_owned(),
                };

                assert_eq!(
                    format!("{warning:?}"),
                    r#"WarningKind::IllegalTableFormat { format: "xyz" }"#
                );
            }

            #[test]
            fn table_column_width_exceeds_maximum() {
                let warning = WarningKind::TableColumnWidthExceedsMaximum { total: 120 };

                assert_eq!(
                    format!("{warning:?}"),
                    "WarningKind::TableColumnWidthExceedsMaximum { total: 120 }"
                );
            }

            #[test]
            fn table_column_count_clamped() {
                let warning = WarningKind::TableColumnCountClamped { limit: 1_000 };
                let debug_output = format!("{:?}", warning);
                assert_eq!(
                    debug_output,
                    "WarningKind::TableColumnCountClamped { limit: 1000 }"
                );
            }

            #[test]
            fn skipping_reference_to_missing_attribute() {
                let warning = WarningKind::SkippingReferenceToMissingAttribute {
                    name: "name".to_string(),
                };
                let debug_output = format!("{:?}", warning);
                assert_eq!(
                    debug_output,
                    "WarningKind::SkippingReferenceToMissingAttribute { name: \"name\" }"
                );
            }

            #[test]
            fn invalid_substitution_type_for_stem_macro() {
                let warning = WarningKind::InvalidSubstitutionTypeForStemMacro {
                    subs: "bogus".to_string(),
                };
                let debug_output = format!("{:?}", warning);
                assert_eq!(
                    debug_output,
                    "WarningKind::InvalidSubstitutionTypeForStemMacro { subs: \"bogus\" }"
                );
            }

            #[test]
            fn invalid_substitution_type_for_passthrough_macro() {
                let warning = WarningKind::InvalidSubstitutionTypeForPassthroughMacro {
                    subs: "bogus".to_string(),
                };
                let debug_output = format!("{:?}", warning);
                assert_eq!(
                    debug_output,
                    "WarningKind::InvalidSubstitutionTypeForPassthroughMacro { subs: \"bogus\" }"
                );
            }

            #[test]
            fn invalid_substitution_type_for_block() {
                let warning = WarningKind::InvalidSubstitutionTypeForBlock {
                    subs: "bogus".to_string(),
                };
                let debug_output = format!("{:?}", warning);
                assert_eq!(
                    debug_output,
                    "WarningKind::InvalidSubstitutionTypeForBlock { subs: \"bogus\" }"
                );
            }

            #[test]
            fn invalid_footnote_reference() {
                let warning = WarningKind::InvalidFootnoteReference {
                    id: "fn1".to_string(),
                };
                let debug_output = format!("{:?}", warning);
                assert_eq!(
                    debug_output,
                    "WarningKind::InvalidFootnoteReference { id: \"fn1\" }"
                );
            }

            #[test]
            fn deprecated_footnoteref_macro() {
                let warning = WarningKind::DeprecatedFootnoterefMacro {
                    macro_text: "footnoteref:[fn1]".to_string(),
                };
                let debug_output = format!("{:?}", warning);
                assert_eq!(
                    debug_output,
                    "WarningKind::DeprecatedFootnoterefMacro { macro_text: \"footnoteref:[fn1]\" }"
                );
            }

            #[test]
            fn include_file_not_found() {
                let warning = WarningKind::IncludeFileNotFound {
                    target: "content.adoc".to_string(),
                };
                let debug_output = format!("{:?}", warning);
                assert_eq!(
                    debug_output,
                    "WarningKind::IncludeFileNotFound { target: \"content.adoc\" }"
                );
            }

            #[test]
            fn include_file_not_readable() {
                let warning = WarningKind::IncludeFileNotReadable {
                    target: "content.adoc".to_string(),
                };
                let debug_output = format!("{:?}", warning);
                assert_eq!(
                    debug_output,
                    "WarningKind::IncludeFileNotReadable { target: \"content.adoc\" }"
                );
            }

            #[test]
            fn include_file_not_decodable() {
                let warning = WarningKind::IncludeFileNotDecodable {
                    target: "content.adoc".to_string(),
                };
                let debug_output = format!("{:?}", warning);
                assert_eq!(
                    debug_output,
                    "WarningKind::IncludeFileNotDecodable { target: \"content.adoc\" }"
                );
            }

            #[test]
            fn include_dropped_due_to_missing_attribute() {
                let warning = WarningKind::IncludeDroppedDueToMissingAttribute {
                    directive: "include::{foodir}/include-file.adoc[]".to_string(),
                };

                let debug_output = format!("{:?}", warning);

                assert_eq!(
                    debug_output,
                    "WarningKind::IncludeDroppedDueToMissingAttribute { directive: \"include::{foodir}/include-file.adoc[]\" }"
                );
            }

            #[test]
            fn max_include_depth_exceeded() {
                let warning = WarningKind::MaxIncludeDepthExceeded { limit: 64 };
                let debug_output = format!("{:?}", warning);
                assert_eq!(
                    debug_output,
                    "WarningKind::MaxIncludeDepthExceeded { limit: 64 }"
                );
            }

            #[test]
            fn max_include_count_exceeded() {
                let warning = WarningKind::MaxIncludeCountExceeded { limit: 10000 };
                let debug_output = format!("{:?}", warning);
                assert_eq!(
                    debug_output,
                    "WarningKind::MaxIncludeCountExceeded { limit: 10000 }"
                );
            }

            #[test]
            fn max_include_size_exceeded() {
                let warning = WarningKind::MaxIncludeSizeExceeded { limit: 64 };
                let debug_output = format!("{:?}", warning);
                assert_eq!(
                    debug_output,
                    "WarningKind::MaxIncludeSizeExceeded { limit: 64 }"
                );
            }

            #[test]
            fn recursive_include() {
                let warning = WarningKind::RecursiveInclude {
                    target: "a.adoc".to_owned(),
                };
                let debug_output = format!("{:?}", warning);
                assert_eq!(
                    debug_output,
                    "WarningKind::RecursiveInclude { target: \"a.adoc\" }"
                );
            }

            #[test]
            fn max_block_nesting_exceeded() {
                let warning = WarningKind::MaxBlockNestingExceeded { limit: 64 };
                let debug_output = format!("{:?}", warning);
                assert_eq!(
                    debug_output,
                    "WarningKind::MaxBlockNestingExceeded { limit: 64 }"
                );
            }

            #[test]
            fn max_passthrough_nesting_exceeded() {
                let warning = WarningKind::MaxPassthroughNestingExceeded { limit: 32 };
                let debug_output = format!("{:?}", warning);
                assert_eq!(
                    debug_output,
                    "WarningKind::MaxPassthroughNestingExceeded { limit: 32 }"
                );
            }

            #[test]
            fn max_attribute_expansion_exceeded() {
                let warning = WarningKind::MaxAttributeExpansionExceeded { limit: 1024 };
                let debug_output = format!("{:?}", warning);
                assert_eq!(
                    debug_output,
                    "WarningKind::MaxAttributeExpansionExceeded { limit: 1024 }"
                );
            }

            #[test]
            fn indent_width_clamped() {
                let warning = WarningKind::IndentWidthClamped {
                    attribute: "tabsize".to_string(),
                    maximum: 256,
                };
                let debug_output = format!("{:?}", warning);

                assert_eq!(
                    debug_output,
                    "WarningKind::IndentWidthClamped { attribute: \"tabsize\", maximum: 256 }"
                );
            }

            #[test]
            fn non_utf8_include_encoding() {
                let warning = WarningKind::NonUtf8IncludeEncoding {
                    encoding: "iso-8859-1".to_string(),
                };
                let debug_output = format!("{:?}", warning);
                assert_eq!(
                    debug_output,
                    "WarningKind::NonUtf8IncludeEncoding { encoding: \"iso-8859-1\" }"
                );
            }

            #[test]
            fn malformed_conditional_directive() {
                let warning = WarningKind::MalformedConditionalDirective {
                    reason: "missing target".to_string(),
                    directive: "ifdef::[]".to_string(),
                };
                let debug_output = format!("{:?}", warning);
                assert_eq!(
                    debug_output,
                    "WarningKind::MalformedConditionalDirective { reason: \"missing target\", directive: \"ifdef::[]\" }"
                );
            }

            #[test]
            fn unmatched_conditional_directive() {
                let warning = WarningKind::UnmatchedConditionalDirective {
                    directive: "endif::on-quest[]".to_string(),
                };
                let debug_output = format!("{:?}", warning);
                assert_eq!(
                    debug_output,
                    "WarningKind::UnmatchedConditionalDirective { directive: \"endif::on-quest[]\" }"
                );
            }

            #[test]
            fn mismatched_conditional_directive() {
                let warning = WarningKind::MismatchedConditionalDirective {
                    directive: "endif::on-journey[]".to_string(),
                };
                let debug_output = format!("{:?}", warning);
                assert_eq!(
                    debug_output,
                    "WarningKind::MismatchedConditionalDirective { directive: \"endif::on-journey[]\" }"
                );
            }

            #[test]
            fn unterminated_conditional_directive() {
                let warning = WarningKind::UnterminatedConditionalDirective {
                    directive: "ifdef::on-quest[]".to_string(),
                };
                let debug_output = format!("{:?}", warning);
                assert_eq!(
                    debug_output,
                    "WarningKind::UnterminatedConditionalDirective { directive: \"ifdef::on-quest[]\" }"
                );
            }

            #[test]
            fn include_tag_not_found() {
                let warning = WarningKind::IncludeTagNotFound {
                    tags: "tag 'no-such-tag'".to_string(),
                };
                let debug_output = format!("{:?}", warning);
                assert_eq!(
                    debug_output,
                    "WarningKind::IncludeTagNotFound { tags: \"tag 'no-such-tag'\" }"
                );
            }

            #[test]
            fn include_tag_unclosed() {
                let warning = WarningKind::IncludeTagUnclosed {
                    tag: "'a'".to_string(),
                };
                let debug_output = format!("{:?}", warning);
                assert_eq!(
                    debug_output,
                    "WarningKind::IncludeTagUnclosed { tag: \"'a'\" }"
                );
            }

            #[test]
            fn include_tag_mismatched_end() {
                let warning = WarningKind::IncludeTagMismatchedEnd {
                    expected: "'b'".to_string(),
                    found: "'a'".to_string(),
                };
                let debug_output = format!("{:?}", warning);
                assert_eq!(
                    debug_output,
                    "WarningKind::IncludeTagMismatchedEnd { expected: \"'b'\", found: \"'a'\" }"
                );
            }

            #[test]
            fn include_tag_unexpected_end() {
                let warning = WarningKind::IncludeTagUnexpectedEnd {
                    tag: "'a'".to_string(),
                };
                let debug_output = format!("{:?}", warning);
                assert_eq!(
                    debug_output,
                    "WarningKind::IncludeTagUnexpectedEnd { tag: \"'a'\" }"
                );
            }

            #[test]
            fn abstract_block_in_book_without_doctitle() {
                let warning = WarningKind::AbstractBlockInBookWithoutDoctitle;
                let debug_output = format!("{:?}", warning);
                assert_eq!(
                    debug_output,
                    "WarningKind::AbstractBlockInBookWithoutDoctitle"
                );
            }

            #[test]
            fn possible_invalid_reference() {
                let warning = WarningKind::PossibleInvalidReference {
                    target: "foobaz".to_string(),
                };
                let debug_output = format!("{:?}", warning);
                assert_eq!(
                    debug_output,
                    "WarningKind::PossibleInvalidReference { target: \"foobaz\" }"
                );
            }

            #[test]
            fn unsafe_link_scheme_rejected() {
                let warning = WarningKind::UnsafeLinkSchemeRejected {
                    target: "javascript:alert(1)".to_string(),
                };
                let debug_output = format!("{:?}", warning);
                assert_eq!(
                    debug_output,
                    "WarningKind::UnsafeLinkSchemeRejected { target: \"javascript:alert(1)\" }"
                );
            }

            #[test]
            fn unknown_block_style() {
                let warning = WarningKind::UnknownBlockStyle {
                    context: "open".to_string(),
                    style: "foo".to_string(),
                };
                let debug_output = format!("{:?}", warning);
                assert_eq!(
                    debug_output,
                    "WarningKind::UnknownBlockStyle { context: \"open\", style: \"foo\" }"
                );
            }

            #[test]
            fn unknown_block_macro() {
                let warning = WarningKind::UnknownBlockMacro {
                    name: "foo".to_string(),
                };
                assert_eq!(
                    format!("{warning:?}"),
                    "WarningKind::UnknownBlockMacro { name: \"foo\" }"
                );
            }

            #[test]
            fn optional_include_file_not_found() {
                let warning = WarningKind::OptionalIncludeFileNotFound {
                    target: "foo".to_string(),
                };
                assert_eq!(
                    format!("{warning:?}"),
                    "WarningKind::OptionalIncludeFileNotFound { target: \"foo\" }"
                );
            }

            #[test]
            fn optional_include_file_not_readable() {
                let warning = WarningKind::OptionalIncludeFileNotReadable {
                    target: "foo".to_string(),
                };
                assert_eq!(
                    format!("{warning:?}"),
                    "WarningKind::OptionalIncludeFileNotReadable { target: \"foo\" }"
                );
            }

            #[test]
            fn optional_include_file_not_decodable() {
                let warning = WarningKind::OptionalIncludeFileNotDecodable {
                    target: "foo".to_string(),
                };
                assert_eq!(
                    format!("{warning:?}"),
                    "WarningKind::OptionalIncludeFileNotDecodable { target: \"foo\" }"
                );
            }

            #[test]
            fn include_line_dropped_due_to_missing_attribute() {
                let warning = WarningKind::IncludeLineDroppedDueToMissingAttribute {
                    directive: "foo".to_string(),
                };
                assert_eq!(
                    format!("{warning:?}"),
                    "WarningKind::IncludeLineDroppedDueToMissingAttribute { directive: \"foo\" }"
                );
            }

            #[test]
            fn optional_include_dropped_due_to_missing_attribute() {
                let warning = WarningKind::OptionalIncludeDroppedDueToMissingAttribute {
                    directive: "foo".to_string(),
                };
                assert_eq!(
                    format!("{warning:?}"),
                    "WarningKind::OptionalIncludeDroppedDueToMissingAttribute { directive: \"foo\" }"
                );
            }
        }

        mod severity {
            use crate::warnings::{WarningKind, WarningSeverity};

            #[test]
            fn unknown_block_style_is_debug() {
                let warning = WarningKind::UnknownBlockStyle {
                    context: "open".to_string(),
                    style: "foo".to_string(),
                };
                assert_eq!(warning.severity(), WarningSeverity::Debug);
            }

            #[test]
            fn unknown_block_macro_is_debug() {
                let warning = WarningKind::UnknownBlockMacro {
                    name: "foo".to_string(),
                };
                assert_eq!(warning.severity(), WarningSeverity::Debug);
            }

            #[test]
            fn most_types_are_warning() {
                assert_eq!(
                    WarningKind::AttributeValueMissingTerminatingQuote.severity(),
                    WarningSeverity::Warning
                );
            }

            #[test]
            fn debug_is_less_severe_than_warning() {
                assert!(WarningSeverity::Debug < WarningSeverity::Info);
                assert!(WarningSeverity::Info < WarningSeverity::Warning);
            }

            #[test]
            fn impl_debug() {
                assert_eq!(
                    format!("{:?}", WarningSeverity::Debug),
                    "WarningSeverity::Debug"
                );
                assert_eq!(
                    format!("{:?}", WarningSeverity::Info),
                    "WarningSeverity::Info"
                );
                assert_eq!(
                    format!("{:?}", WarningSeverity::Warning),
                    "WarningSeverity::Warning"
                );
            }
        }
    }

    mod match_and_warnings {
        use crate::warnings::{MatchAndWarnings, Warning, WarningKind};

        #[test]
        fn impl_clone() {
            // Silly test to mark the #[derive(...)] line as covered.
            let maw1 = MatchAndWarnings {
                item: "xyz",
                warnings: vec![Warning::new(
                    crate::Span::new("abc"),
                    WarningKind::AttributeValueMissingTerminatingQuote,
                )],
            };

            let maw2 = maw1.clone();
            assert_eq!(maw1, maw2);
        }

        #[test]
        fn unwrap_if_no_warnings() {
            let maw = MatchAndWarnings {
                item: "xyz",
                warnings: vec![],
            };

            let item = maw.unwrap_if_no_warnings();
            assert_eq!(item, "xyz");
        }

        #[test]
        #[should_panic]
        fn unwrap_if_no_warnings_panic() {
            let maw = MatchAndWarnings {
                item: "xyz",
                warnings: vec![Warning::new(
                    crate::Span::new("abc"),
                    WarningKind::AttributeValueMissingTerminatingQuote,
                )],
            };

            let _ = maw.unwrap_if_no_warnings();

            // There are warnings so this should panic.
        }
    }
}
