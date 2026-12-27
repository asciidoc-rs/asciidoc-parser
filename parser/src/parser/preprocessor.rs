use std::{
    borrow::Cow,
    collections::{HashMap, HashSet},
    num::IntErrorKind,
    sync::{Arc, LazyLock, Mutex, PoisonError},
};

use regex::{Captures, Regex, Replacer};

use crate::{
    HasSpan, Parser, SafeMode, Span,
    attributes::{Attrlist, AttrlistContext},
    blocks::{
        BreakType, ListItemMarker, RawDelimitedBlock, TableBlock,
        metadata::block_title_text,
        quote::is_quote_verse_delimiter,
        simple::{interrupts_paragraph, is_block_macro_line, is_comment_line},
        verbatim_indent::set_block_indent,
    },
    content::AttributeMissing,
    document::{
        Attribute, Header, InterpretedValue, is_document_metadata_line,
        leading_run_style_is_discrete, metadata_line_block_style,
        metadata_line_block_style_is_discrete, title_marker,
    },
    parser::{
        DeferredWarning, Fidelity, IncludeContext, IncludeResolution, SourceLine, SourceMap,
        Transform, attribute_lookup_name, is_uri_ish,
    },
    span::MatchedItem,
    warnings::{Warning, WarningKind},
};

/// Given a root file (initial input to `Parser::parse`), convert this into a
/// `String` suitable for regular parsing and a `SourceMap` that maps line
/// numbers in the parse-ready text back to original input file and line
/// numbers.
///
/// This function handles [include file] and [conditional] processing.
///
/// Any warnings raised during preprocessing (e.g. an include directive whose
/// target could not be resolved) are returned as [`DeferredWarning`]s, located
/// by byte offset within the returned (preprocessed) source. `Document::parse`
/// reconstitutes them into spanned [`Warning`]s once it owns that source.
///
/// The fourth returned value lists the AsciiDoc files this pass included, each
/// paired with whether it was included in full; see the `includes` field of
/// [`PreprocessorState`]. `Parser::parse_deferred` folds these into the
/// document's [`Catalog`](crate::document::Catalog).
///
/// [include file]: https://docs.asciidoctor.org/asciidoc/latest/directives/include/
/// [conditional]: https://docs.asciidoctor.org/asciidoc/latest/directives/conditionals/
pub(crate) fn preprocess(
    source: &str,
    parser: &Parser,
) -> (String, SourceMap, Vec<DeferredWarning>, Vec<(String, bool)>) {
    preprocess_source(
        source,
        parser,
        parser.primary_file_name.as_deref(),
        false,
        true,
    )
}

/// Like [`preprocess`], but treats `initial_file_name` (rather than the
/// parser's `primary_file_name`) as the file the top-level `source` came from.
///
/// This is used to preprocess the content of an AsciiDoc table cell, which the
/// cell reached from some enclosing file: naming that file lets an unresolved
/// `include::` directive inside the cell report the correct originating file in
/// its "Unresolved directive in …" replacement, matching Asciidoctor.
/// `included` tells whether that file is an included file or the root document.
///
/// Unlike [`preprocess`], this reads no document header from `source`: the
/// directives in it see the attributes of `parser` as they stand. Asciidoctor
/// preprocesses the first line of a cell with a reader of its own over the
/// enclosing document, which parses no header.
pub(crate) fn preprocess_with_initial_file_name(
    source: &str,
    parser: &Parser,
    initial_file_name: Option<&str>,
    included: bool,
) -> (String, SourceMap, Vec<DeferredWarning>, Vec<(String, bool)>) {
    preprocess_source(source, parser, initial_file_name, included, false)
}

/// Preprocesses `source` as [`preprocess`] and
/// [`preprocess_with_initial_file_name`] do. With `in_document` set, `source`
/// is a document, whose header this pass follows so that a directive sees what
/// the header has assigned by then (see [`HeaderTracker`]).
fn preprocess_source(
    source: &str,
    parser: &Parser,
    initial_file_name: Option<&str>,
    included: bool,
    in_document: bool,
) -> (String, SourceMap, Vec<DeferredWarning>, Vec<(String, bool)>) {
    // Short-circuit if the original source document has no pre-processor
    // directives. `if` covers `ifdef`/`ifndef`/`ifeval`; `endif` is checked
    // separately because it does not share that prefix, and a stray `endif`
    // (with no opening conditional) is itself a directive that must be
    // processed — otherwise it would be emitted as literal content and its
    // unmatched-directive diagnostic would be lost.
    if !source.starts_with("include::")
        && !source.starts_with("if")
        && !source.starts_with("endif::")
        && !source.starts_with("\\if")
        && !source.starts_with("\\endif::")
        && !source.contains("\ninclude::")
        && !source.contains("\nif")
        && !source.contains("\nendif::")
        && !source.contains("\n\\if")
        && !source.contains("\n\\endif::")
        && !source.starts_with("\\include::")
        && !source.contains("\n\\include::")
        && initial_file_name.is_none()
    {
        return (source.to_owned(), SourceMap::default(), vec![], vec![]);
    }

    // We use a temporary clone of the parser to track document attribute values
    // while parsing. These get recalculated again later when doing the full
    // document parsing.
    let mut temp_parser = parser.clone();
    let mut state = PreprocessorState::new(&mut temp_parser);
    state.included = included;

    if in_document {
        state.header = Some(HeaderTracker::new(parser));
    }

    state.process_adoc_include(source, initial_file_name, &Reindented::default());

    // Any conditional directive still open once the whole source has been
    // processed was never closed by a matching `endif`.
    state.emit_unterminated_conditional_warnings();

    (
        state.output,
        state.source_map,
        state.warnings,
        state.includes,
    )
}

#[derive(Debug)]
struct PreprocessorState<'p> {
    parser: &'p mut Parser,

    /// Set until the first blank line. Up to there, an attribute entry may
    /// stand on any line that is not part of the text of a block (see
    /// [`FirstBodyLines`]).
    in_document_header: bool,

    /// Set while the next line can be an attribute entry.
    can_have_attribute: bool,

    /// What the lines above the first blank line leave open, once they have
    /// reached the document's body.
    first_body_lines: FirstBodyLines,

    include_depth: usize,

    /// Whether the file being processed is an included file, rather than the
    /// root document. File names can't tell the two apart, because an included
    /// file can have the same name as the root document. Nor can
    /// [`include_depth`](Self::include_depth): a table cell that came from an
    /// included file is preprocessed in a pass of its own, which starts from
    /// depth 0.
    included: bool,
    output_line_number: usize,
    output: String,
    source_map: SourceMap,

    /// The [`Fidelity`] currently in effect for emitted lines — that of the
    /// segment governing the current output run, or [`Fidelity::Verbatim`] when
    /// no segment has been appended for it yet (e.g. the root document's
    /// leading lines, which map implicitly). A new segment is started
    /// whenever the line being emitted has a different fidelity, so a
    /// verbatim run interrupted by a transformed line splits into separate
    /// segments. See [`record_origin`].
    ///
    /// [`record_origin`]: Self::record_origin
    current_fidelity: Fidelity,

    warnings: Vec<DeferredWarning>,

    /// AsciiDoc files included by directives written in the outermost document,
    /// in the order the `include::` directives were processed. Each entry pairs
    /// the include target (relative to the outermost document, AsciiDoc
    /// extension removed) with whether that directive merged the file *in full*
    /// (`true`) or only a `lines`/`tag(s)` portion of it (`false`); the same
    /// file may appear more than once. `Parser::parse_deferred` replays these
    /// through
    /// [`Catalog::register_include`](crate::document::Catalog::register_include),
    /// which resolves the full/partial value (a full include wins), so an
    /// inter-document cross reference to an included file can collapse to a
    /// same-document one.
    ///
    /// A directive in a *nested* include (depth 2 and below) is not recorded:
    /// its target is relative to the file containing it, not the outermost
    /// document, so registering it as written could falsely collapse a
    /// root-relative xref that names a different file.
    includes: Vec<(String, bool)>,

    /// The include-depth limit currently in effect, or `None` when
    /// `max-include-depth` is 0 — which disables the include directive
    /// entirely. See [`MaxIncludeDepth`].
    max_include_depth: Option<MaxIncludeDepth>,

    /// The `max-include-count` limit, or `None` when the attribute is unset
    /// (no limit). See [`IncludeBudget`].
    max_include_count: Option<usize>,

    /// The `max-include-size` limit in bytes, or `None` when the attribute is
    /// unset (no limit). See [`IncludeBudget`].
    max_include_size: Option<usize>,

    /// The AsciiDoc includes currently being expanded, outermost first: each
    /// entry pairs the target (resolved against the including file) with the
    /// directive's attribute list, both after attribute substitution. An
    /// include directive that matches an entry would only expand the same
    /// content again, so it is refused with a [`RecursiveInclude`](WarningKind::RecursiveInclude) warning. The
    /// attribute list is part of the key so that a file may still include a
    /// different tagged region (or line range) of itself.
    include_path: Vec<(String, String)>,

    /// Stack of open conditional preprocessor directives (`ifdef`, `ifndef`,
    /// `ifeval`). Each entry records whether the lines it encloses are
    /// currently being skipped. See [`process_conditional_directive`].
    ///
    /// [`process_conditional_directive`]: Self::process_conditional_directive
    conditional_stack: Vec<Conditional>,

    /// Where this pass stands in the document header, when `source` is a
    /// document (see [`HeaderTracker`]); `None` for the first line of a table
    /// cell, and once the header has ended.
    header: Option<HeaderTracker<'p>>,
}

/// Where the preprocessor stands in the document header, so that a directive
/// sees the attributes that the header has assigned by the time Asciidoctor
/// evaluates it.
///
/// Asciidoctor evaluates a directive when its reader reaches it, which is when
/// the parser asks for the line after it. Its header parser asks for that line
/// at these points (`Parser.parse_document_header`, `parse_header_metadata`):
///
/// - Directly below the title line, before the title assigns `doctitle`: the
///   parser reads one line past the title before it reads the title
///   (`is_next_line_doctitle?` peeks two lines).
/// - Further down the header, once the title line, the author line and the
///   revision line have each assigned their attributes, the author line its
///   `authorcount` included.
/// - In the body, once the end of the header has derived the rest: the authors
///   that `:author:` and `:authors:` entries name, the `authorcount` of a
///   header without an author line, and the `doctitle` that a `:doctitle:` or
///   `:title:` entry supplies. Two places in the body come before that, though.
///   Below a header with an author line, the parser skips the blank lines that
///   end it before it derives those, so a directive above the first line of the
///   body sees only what the header's lines assigned. And in a document without
///   a title the end of the header comes once the first line of the body and
///   the line after it have been read (the same two-line look-ahead), so a
///   directive above either one sees no `authorcount` yet.
///
/// The tracker follows the lines this pass emits to tell where it stands. The
/// values themselves come from [`Header`], run over the output so far on a
/// copy of [`origin`](Self::origin), which is the parser the document's header
/// will be parsed with: [`Header::read_lines`] for a point inside the header,
/// [`Header::parse`] at its end. The attributes it leaves replace this pass's
/// own, so a directive sees them as the header assigned them, entries
/// included. That happens a bounded number of times per document (at the line
/// below the title, after an author or revision line if a directive follows,
/// and at the end), each over no more than the header, so the pass stays linear
/// in the size of the document.
#[derive(Debug)]
struct HeaderTracker<'p> {
    /// The parser the pass started from, before any of its own changes.
    origin: &'p Parser,

    phase: HeaderPhase,

    /// Set when the line just read may be the document title: a section title
    /// of any level, below nothing that keeps it from being one. Whether it
    /// is, and what it assigns, is settled by [`Header`] when the next line is
    /// read: the position is then [`HeaderPhase::AfterTitle`] if it is, and
    /// the end of a header without a title if not.
    title_pending: bool,

    /// Set when the author or revision line has been read and the attributes
    /// it assigns have not been brought in yet. They are brought in before the
    /// next directive is evaluated, so a header without one never needs them.
    stale: bool,

    /// The output line that was last classified (see
    /// [`note_line`](Self::note_line)), so that a line noted before it is
    /// processed and again as it is emitted counts once.
    last_noted_line: Option<usize>,
}

impl<'p> HeaderTracker<'p> {
    fn new(origin: &'p Parser) -> Self {
        Self {
            origin,
            phase: HeaderPhase::BeforeTitle {
                discrete: false,
                block_title: false,
                has_reference: false,
            },
            title_pending: false,
            stale: false,
            last_noted_line: None,
        }
    }

    /// Follows the header past `text`, the line that is about to become line
    /// `line_number` of `output`. Returns `false` once the header has ended,
    /// with the attributes of the finished header brought into `parser`.
    ///
    /// A line may be noted more than once (before it is processed and as it
    /// is emitted); only the first counts.
    fn note_line(
        &mut self,
        text: &str,
        line_number: usize,
        output: &str,
        parser: &mut Parser,
    ) -> bool {
        if self.last_noted_line == Some(line_number) {
            return true;
        }

        self.last_noted_line = Some(line_number);

        if self.title_pending {
            self.title_pending = false;

            // The line above was read as the title once this one was. When
            // the header finds that it was not the title after all, it was
            // the first line of a document without one, and this line is the
            // one after it.
            if !self.read_lines(output, parser) {
                self.finish(output, parser);
                return false;
            }
        }

        let origin = self.origin;
        let run_is_discrete = || leading_run_style_is_discrete(output, origin);

        match self.phase.after_line(text, run_is_discrete) {
            HeaderStep::To(phase) => self.phase = phase,

            HeaderStep::Assigned(phase) => {
                self.phase = phase;
                self.stale = true;
            }

            HeaderStep::Title => {
                self.phase = HeaderPhase::AfterTitle;
                self.title_pending = true;
            }

            HeaderStep::End => {
                self.finish(output, parser);
                return false;
            }
        }

        true
    }

    /// Brings into `parser` the attributes that the header's lines in
    /// `output` have assigned (see [`Header::read_lines`]), and returns
    /// whether the header has a title line.
    fn read_lines(&mut self, output: &str, parser: &mut Parser) -> bool {
        self.stale = false;

        let mut header_parser = self.origin.clone();
        let has_title = Header::read_lines(Span::new(output), &mut header_parser);

        parser.attribute_values = header_parser.attribute_values;
        has_title
    }

    /// Brings into `parser` the attributes of the finished header that
    /// `output` ends with, as the document's body will see them (see
    /// [`Header::parse`]).
    fn finish(&self, output: &str, parser: &mut Parser) {
        let mut header_parser = self.origin.clone();
        let _ = Header::parse(Span::new(output), &mut header_parser);
        header_parser.derive_attributes_from_header();

        parser.attribute_values = header_parser.attribute_values;
    }
}

/// A position in the document header, as [`HeaderTracker`] follows it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum HeaderPhase {
    /// Above the document title, or above the first line of a document
    /// without one: among blank lines, comments, attribute entries, and block
    /// attribute and title lines, which Asciidoctor reads as metadata of the
    /// block below. `discrete` records whether these give that block a
    /// `discrete` or `float` style, and `block_title` whether one is a block
    /// title; either keeps a title line below them from being the document
    /// title.
    ///
    /// `has_reference` records whether a block attribute line among them
    /// holds an attribute reference. Its style is not read from the raw text:
    /// at the line below the run, the header's reading of the run's style
    /// stands in for `discrete` (see [`leading_run_style_is_discrete`]),
    /// because the header resolves the reference with its own attributes,
    /// entries included that this pass has not applied (see
    /// `can_have_attribute`), as Asciidoctor does.
    BeforeTitle {
        discrete: bool,
        block_title: bool,
        has_reference: bool,
    },

    /// Below the title line, above the author line.
    AfterTitle,

    /// Below the author line, above the revision line.
    AfterAuthorLine,

    /// Below the revision line.
    AfterRevisionLine,

    /// Below a header with an author line, which a blank line has ended, and
    /// above the first line of the body.
    BeforeBody,

    /// The first line of a document without a title has been read.
    FirstLineRead,
}

/// What the last line emitted leaves open, in the lines of a document's body
/// that no blank line separates from the start of the document: those of a
/// document without a title, or the ones directly below a revision line.
///
/// An attribute entry among them is one only between blocks. Asciidoctor takes
/// a line shaped like one for text inside a paragraph, a list item, or a
/// verbatim block, where it assigns nothing for a directive below it to see.
#[derive(Clone, Debug, Eq, PartialEq)]
enum FirstBodyLines {
    /// Nothing: a block has ended, or its metadata has been read, or the body
    /// has not begun. `style` is the one that the metadata gives the block
    /// below, as far as it matters here.
    BetweenBlocks { style: PendingStyle },

    /// The text of a paragraph, which a block attribute line or a delimiter
    /// ends.
    Paragraph,

    /// The text of a list item, which a delimiter ends. A block attribute line
    /// belongs to the item.
    ListItem,

    /// The content of a verbatim block or a table, up to this delimiter.
    Verbatim(String),
}

/// The style that metadata gives the block below it, sorted by which delimited
/// blocks it turns into verbatim ones.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum PendingStyle {
    /// `listing`, `literal`, `pass` or `source`: an open block.
    Verbatim,

    /// `verse`: an open block or a quote block.
    Verse,

    /// No style, or any other one.
    Other,
}

impl FirstBodyLines {
    /// Nothing is open, and no style is pending.
    const START: Self = Self::BetweenBlocks {
        style: PendingStyle::Other,
    };

    /// What is open below `text`, a line that is neither blank nor inside a
    /// comment block.
    fn after_line(self, text: &str) -> Self {
        let line = Span::new(text);

        if let Self::Verbatim(delimiter) = &self {
            return if text == delimiter { Self::START } else { self };
        }

        if is_comment_line(text) {
            return self;
        }

        if is_comment_block_delimiter(text) {
            // Block metadata carries across a comment block.
            return match self {
                Self::BetweenBlocks { .. } => self,
                _ => Self::START,
            };
        }

        if text.starts_with("```") && RawDelimitedBlock::is_valid_delimiter(&line) {
            // The closing fence has no language.
            return Self::Verbatim("```".to_owned());
        }

        if RawDelimitedBlock::is_valid_delimiter(&line) || TableBlock::is_table_delimiter(&line) {
            return Self::Verbatim(text.to_owned());
        }

        let style = match self {
            Self::BetweenBlocks { style } => style,
            _ => PendingStyle::Other,
        };

        match (text, style) {
            ("--", PendingStyle::Verbatim | PendingStyle::Verse) => {
                return Self::Verbatim(text.to_owned());
            }

            _ if style == PendingStyle::Verse && is_quote_verse_delimiter(&line) => {
                return Self::Verbatim(text.to_owned());
            }

            _ => {}
        }

        match self {
            Self::ListItem if text.starts_with('[') => self,
            Self::Paragraph | Self::ListItem if !interrupts_paragraph(&line) => self,
            _ if ListItemMarker::starts_with_marker(line) => Self::ListItem,

            _ if is_document_metadata_line(line) => Self::BetweenBlocks {
                style: match metadata_line_block_style(line) {
                    Some("listing" | "literal" | "pass" | "source") => PendingStyle::Verbatim,
                    Some("verse") => PendingStyle::Verse,
                    Some(_) => PendingStyle::Other,
                    None => style,
                },
            },

            _ if HeaderLine::of(text) == HeaderLine::AttributeEntry
                || block_title_text(line).is_some() =>
            {
                Self::BetweenBlocks { style }
            }

            _ if interrupts_paragraph(&line)
                || title_marker(line).is_some()
                || BreakType::from_line(text).is_some()
                || is_block_macro_line(line) =>
            {
                Self::START
            }

            _ => Self::Paragraph,
        }
    }
}

/// What a line that the preprocessor emits is to the header.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum HeaderLine {
    Blank,

    /// A line comment, or the opening delimiter of a comment block (whose
    /// other lines are not classified).
    Comment,

    AttributeEntry,
    Other,
}

impl HeaderLine {
    fn of(text: &str) -> Self {
        if text.is_empty() {
            Self::Blank
        } else if (text.starts_with("//") && !text.starts_with("///"))
            || is_comment_block_delimiter(text)
        {
            Self::Comment
        } else if text.starts_with(':') && Attribute::is_entry(Span::new(text)) {
            Self::AttributeEntry
        } else {
            Self::Other
        }
    }
}

/// What reading a line does to the position in the header (see
/// [`HeaderPhase::after_line`]).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum HeaderStep {
    /// The position becomes this phase.
    To(HeaderPhase),

    /// The line was the author or revision line, whose attributes have to be
    /// brought in before the next directive; the position becomes this phase.
    Assigned(HeaderPhase),

    /// The line looks like the document title (see
    /// [`HeaderTracker::title_pending`]).
    Title,

    /// The header ends before this line is processed.
    End,
}

impl HeaderPhase {
    /// Where reading `text` leaves the header, from this phase.
    ///
    /// `run_is_discrete` reports the effective block style of the run above
    /// `text` as the header reads it (see
    /// [`leading_run_style_is_discrete`]). It is called only at the line that
    /// ends a run in which a block attribute line holds an attribute
    /// reference, so at most once per document.
    fn after_line(self, text: &str, run_is_discrete: impl FnOnce() -> bool) -> HeaderStep {
        let line = HeaderLine::of(text);

        match self {
            Self::BeforeTitle {
                discrete,
                block_title,
                has_reference,
            } => {
                if line != HeaderLine::Other {
                    return HeaderStep::To(self);
                }

                let span = Span::new(text);

                if is_document_metadata_line(span) {
                    HeaderStep::To(Self::BeforeTitle {
                        discrete: metadata_line_block_style_is_discrete(span).unwrap_or(discrete),
                        block_title,
                        has_reference: has_reference || span.contains('{'),
                    })
                } else if block_title_text(span).is_some() {
                    HeaderStep::To(Self::BeforeTitle {
                        discrete,
                        block_title: true,
                        has_reference,
                    })
                } else if (has_reference && run_is_discrete()) || (!has_reference && discrete) {
                    // Below a `discrete` or `float` style, Asciidoctor does
                    // not look past this line for a title
                    // (`is_next_line_section?`), and the header without a
                    // title ends with it.
                    HeaderStep::End
                } else if !block_title && title_marker(span).is_some() {
                    // Whether a section title here is the document title
                    // depends on the `leveloffset` in effect, which this pass
                    // may not hold: it does not apply an entry that a comment
                    // follows a blank line with (see `can_have_attribute`),
                    // where the header does. So a section title of any level is
                    // read as the title, and the header settles whether it is
                    // once the next line is read (see
                    // `HeaderTracker::note_line`).
                    HeaderStep::Title
                } else {
                    HeaderStep::To(Self::FirstLineRead)
                }
            }

            Self::AfterTitle => match line {
                HeaderLine::Blank => HeaderStep::End,
                HeaderLine::Comment | HeaderLine::AttributeEntry => HeaderStep::To(self),
                HeaderLine::Other => HeaderStep::Assigned(Self::AfterAuthorLine),
            },

            Self::AfterAuthorLine => match line {
                HeaderLine::Blank => HeaderStep::To(Self::BeforeBody),
                HeaderLine::Comment | HeaderLine::AttributeEntry => HeaderStep::To(self),

                // A line that starts with a colon is not a revision line (see
                // `Header::parse`): it begins the body.
                HeaderLine::Other if text.starts_with(':') => HeaderStep::End,
                HeaderLine::Other => HeaderStep::Assigned(Self::AfterRevisionLine),
            },

            Self::AfterRevisionLine => match line {
                HeaderLine::Blank => HeaderStep::To(Self::BeforeBody),
                HeaderLine::Comment | HeaderLine::AttributeEntry => HeaderStep::To(self),
                HeaderLine::Other => HeaderStep::End,
            },

            Self::BeforeBody => match line {
                HeaderLine::Blank => HeaderStep::To(self),
                _ => HeaderStep::End,
            },

            Self::FirstLineRead => HeaderStep::End,
        }
    }
}

/// How much of the document's total include budget has been spent. See
/// [`Parser::include_budget`](crate::Parser) and the `max-include-count` and
/// `max-include-size` attributes.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct IncludeBudget {
    /// The number of include directives handed to the include file handler.
    count: usize,

    /// The total size, in bytes, of the included content merged so far.
    size: usize,

    /// Set once either limit has been reached. From then on no include
    /// directive is expanded, and no further budget warning is recorded: the
    /// one recorded when the limit was reached already explains why.
    exhausted: bool,
}

/// A document's [`IncludeBudget`], shared by every clone of the [`Parser`] that
/// takes part in the same parse.
///
/// An AsciiDoc table cell is preprocessed on a clone of the parser, and must
/// draw on the same budget as the rest of the document, so the budget is
/// shared rather than copied. It is shared through an [`Arc`] (not an `Rc`)
/// because [`Parser`] is [`Send`]. Only one thread ever touches a given budget
/// — a parse runs on one thread, and
/// [`parse_deferred`](Parser::parse_deferred) starts each parse with a fresh
/// budget — so the [`Mutex`] is never contended; it is there only because
/// sharing a [`Cell`](std::cell::Cell) across an `Arc` would cost the parser
/// its `Send`.
#[derive(Clone, Debug, Default)]
pub(crate) struct SharedIncludeBudget(Arc<Mutex<IncludeBudget>>);

impl SharedIncludeBudget {
    /// Returns the budget spent so far.
    fn get(&self) -> IncludeBudget {
        // A poisoned lock still holds a valid budget: the lock is only ever
        // held to copy an `IncludeBudget` in or out, which cannot leave it
        // half-written.
        *self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Records the budget spent so far.
    fn set(&self, budget: IncludeBudget) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = budget;
    }
}

/// A single open block-form conditional preprocessor directive.
#[derive(Debug)]
struct Conditional {
    /// The directive target used to match a named `endif`. `ifdef`/`ifndef`
    /// store their attribute expression here; `ifeval` stores `None` (it can
    /// only be closed by an anonymous `endif::[]`).
    target: Option<String>,

    /// `true` if the lines enclosed by this directive are being discarded. This
    /// is cumulative: a conditional nested inside a skipped region is itself
    /// skipping, regardless of its own condition.
    skipping: bool,

    /// The opening directive as written (e.g. `ifdef::on-quest[]`), used to
    /// report it if it is never closed. See
    /// [`emit_unterminated_conditional_warnings`].
    ///
    /// [`emit_unterminated_conditional_warnings`]: PreprocessorState::emit_unterminated_conditional_warnings
    directive_text: String,

    /// The originating file and 1-based line of the opening directive, used to
    /// locate an "unterminated" warning at the directive's own line.
    origin: SourceLine,
}

/// The include-depth limit in effect, mirroring Asciidoctor's `@maxdepth`
/// state. Depths count the number of open includes: a directive in the root
/// file is at depth 0, one in a file it includes is at depth 1, and so on.
#[derive(Clone, Copy, Debug)]
struct MaxIncludeDepth {
    /// The absolute limit set by the `max-include-depth` attribute. A `depth`
    /// attribute on an include directive can never raise the effective limit
    /// above this.
    abs: usize,

    /// The depth at which further include directives are refused, compared
    /// against the depth of the file containing the directive. Initially equal
    /// to [`abs`](Self::abs); an include directive's `depth` attribute lowers
    /// it for the span of that include.
    curr: usize,

    /// The limit relative to the file that established it, reported in the
    /// "maximum include depth of N exceeded" diagnostic (matching
    /// Asciidoctor, which reports the requested relative depth rather than
    /// the absolute nesting level).
    rel: usize,
}

impl<'p> PreprocessorState<'p> {
    fn new(parser: &'p mut Parser) -> Self {
        // Asciidoctor reads `max-include-depth` once, when the reader is
        // constructed, so the value in effect at the start of preprocessing
        // governs the entire pass. (The attribute is API-only — see
        // `built_in_attrs.rs` — so the document cannot change it anyway.) The
        // value is coerced as Ruby's `to_i` would; a non-positive result
        // disables the include directive entirely.
        let max_include_depth = match &*parser.attribute_value("max-include-depth") {
            InterpretedValue::Value(value) => ruby_to_i(value),

            // Set with an empty value coerces to 0 (disabled); unset falls
            // back to Asciidoctor's default of 64.
            InterpretedValue::Set => 0,
            InterpretedValue::Unset => 64,
        };

        // A positive value too large for `usize` (possible on 32-bit targets)
        // saturates to an effectively unlimited depth rather than failing the
        // conversion, which would otherwise be mistaken for the "disabled"
        // sentinel. (Ruby's integers are unbounded, so Asciidoctor simply
        // honors such a value as a very large limit.)
        let max_include_depth = (max_include_depth > 0).then(|| {
            let depth = usize::try_from(max_include_depth).unwrap_or(usize::MAX);
            MaxIncludeDepth {
                abs: depth,
                curr: depth,
                rel: depth,
            }
        });

        // The document's total include budget. Both attributes are API-only,
        // so, like `max-include-depth`, they are read once per pass. The
        // amount already spent lives on the parser (see `IncludeBudget`).
        let max_include_count = include_budget_limit(parser, "max-include-count");
        let max_include_size = include_budget_limit(parser, "max-include-size");

        Self {
            parser,
            in_document_header: true,
            can_have_attribute: true,
            first_body_lines: FirstBodyLines::START,
            include_depth: 0,
            included: false,
            output_line_number: 1,
            output: String::new(),
            source_map: SourceMap::default(),
            current_fidelity: Fidelity::Verbatim,
            warnings: vec![],
            includes: vec![],
            max_include_depth,
            max_include_count,
            max_include_size,
            include_path: vec![],
            conditional_stack: vec![],
            header: None,
        }
    }

    /// Follows the document header past `text`, a line about to be emitted
    /// (see [`HeaderTracker`]). This is called before the line is processed:
    /// what the header assigns by the time Asciidoctor asks for the line (the
    /// title's `doctitle`, say, below a title line) is in place for an
    /// attribute entry on it to reference. Once the header has ended, it is
    /// not followed any further.
    fn note_header_line(&mut self, text: &str) {
        if let Some(header) = self.header.as_mut()
            && !header.note_line(text, self.output_line_number, &self.output, self.parser)
        {
            self.header = None;
        }
    }

    /// Settles whether the line below `text`, a line that is being emitted, can
    /// be an attribute entry. `text` is not inside a comment block, and has
    /// been noted (see [`note_header_line`](Self::note_header_line)).
    fn note_body_line(&mut self, text: &str) {
        // The source's lines are trimmed already, but the content of a
        // directive (`ifdef::x[---- ]`) or of a file that is not AsciiDoc may
        // not be.
        let text = text.trim_end();

        if text.is_empty() {
            return;
        }

        if !self.in_document_header {
            self.can_have_attribute = false;
            return;
        }

        // The lines above the first line of a document are the metadata of the
        // block that starts there, whether that is the title or in the body.
        // Any line below the header is in the body.
        let in_header = self.header.as_ref().is_some_and(|header| {
            !matches!(
                header.phase,
                HeaderPhase::BeforeTitle { .. } | HeaderPhase::FirstLineRead
            )
        });

        let above = std::mem::replace(&mut self.first_body_lines, FirstBodyLines::START);

        if !in_header {
            self.first_body_lines = above.after_line(text);
            self.can_have_attribute =
                matches!(self.first_body_lines, FirstBodyLines::BetweenBlocks { .. });
        }
    }

    /// Brings in what an author or revision line read since the last
    /// directive has assigned, before a directive is evaluated.
    fn update_header_values(&mut self) {
        if let Some(header) = self.header.as_mut()
            && header.stale
        {
            header.read_lines(&self.output, self.parser);
        }
    }

    /// Returns `true` if the preprocessor is currently discarding lines because
    /// it is inside a conditional directive whose condition evaluated to false.
    fn skipping(&self) -> bool {
        self.conditional_stack.last().is_some_and(|c| c.skipping)
    }

    fn process_adoc_include(
        &mut self,
        source: &str,
        file_name: Option<&str>,
        reindented: &Reindented,
    ) {
        self.include_depth += 1;

        let mut has_reported_file = file_name.is_none();
        let mut source_span = Span::new(source);

        // Comment-block tracking. Asciidoctor's `PreprocessorReader` never
        // processes preprocessor directives inside a comment block: the parser
        // reads the block's content with line processing disabled. This crate
        // preprocesses in a separate pass, so it tracks that state here. See
        // issue #810.
        //
        // `comment_block_delimiter` is the closing delimiter of the comment
        // block currently open (a `////` run, or the `--` of a `[comment]` open
        // block); `in_comment_paragraph` is set while inside the raw portion of
        // a `[comment]` paragraph; `comment_style_pending` is set once a
        // `[comment]` block style has been seen and holds while the block's
        // remaining metadata is read, until the block it introduces is reached.
        let mut comment_block_delimiter: Option<String> = None;
        let mut in_comment_paragraph = false;
        let mut comment_style_pending = false;

        while !source_span.is_empty() {
            let original_source = source_span;

            let MatchedItem { item: line, after } = source_span.take_line();
            source_span = after;

            let source_line_number = line.line();

            // The fidelity of this line if it is emitted verbatim: `Verbatim`
            // unless the reindent pass for the enclosing include changed this
            // line's content (tab expansion or `indent` normalization). Emit
            // sites that instead rewrite or synthesize a line pass their own
            // fidelity.
            let content_fidelity = reindented.fidelity_for(source_line_number);

            // Inside a comment block, every line is raw: emit it verbatim, with
            // no directive or include processing, until the closing delimiter.
            // Nor is it a line of the document header: the block's opening
            // delimiter stands for the whole block there.
            if let Some(delimiter) = &comment_block_delimiter {
                let closes = line.data() == delimiter;
                self.push_line(
                    line.data(),
                    file_name,
                    source_line_number,
                    content_fidelity,
                    &mut has_reported_file,
                );
                if closes {
                    comment_block_delimiter = None;
                }
                continue;
            }

            // The lines of a `[comment]` paragraph after its first are likewise
            // raw, up to the blank line that ends the paragraph. (Its first
            // line is still processed, matching Asciidoctor's
            // one-line look-ahead: by the time a paragraph is
            // recognized as a comment, the reader has
            // already visited that line.)
            if in_comment_paragraph {
                if line.data().is_empty() {
                    in_comment_paragraph = false;
                }
                self.emit_line(
                    line.data(),
                    file_name,
                    source_line_number,
                    content_fidelity,
                    &mut has_reported_file,
                );
                continue;
            }

            // Conditional preprocessor directives (`ifdef`, `ifndef`, `ifeval`,
            // `endif`) are handled before anything else so they take effect
            // even while a surrounding conditional is skipping (the
            // nesting still has to be tracked to balance the
            // stack).
            if has_conditional_prefix(line.data())
                && let Some(caps) = CONDITIONAL_DIRECTIVE.captures(line.data())
            {
                // A directive line produces no output of its own, so the next
                // emitted line must re-anchor the source map (its original line
                // number no longer matches the output line number).
                has_reported_file = false;

                // A directive as the first content line after `[comment]` ends
                // the block's metadata run (Asciidoctor processes that first
                // line via its one-line look-ahead), so the pending comment
                // style no longer applies.
                comment_style_pending = false;

                if caps.get(1).is_some() {
                    // Escaped directive (e.g. `\ifdef::foo[]`): not processed.
                    // The leading backslash is stripped and the remainder is
                    // emitted literally, matching Asciidoctor — unless we're
                    // skipping, in which case it's discarded like any other
                    // line.
                    if !self.skipping() {
                        // The leading backslash is removed, so the emitted line
                        // no longer matches the origin column-for-column.
                        self.emit_line(
                            &line.data()[1..],
                            file_name,
                            source_line_number,
                            Fidelity::Transformed(Transform::Rewritten),
                            &mut has_reported_file,
                        );
                    }
                } else {
                    self.process_conditional_directive(
                        &caps[2],
                        caps.get(3).map_or("", |m| m.as_str()),
                        caps.get(4).map_or("", |m| m.as_str()),
                        file_name,
                        source_line_number,
                        &mut has_reported_file,
                    );
                }

                continue;
            }

            // While skipping (inside a conditional whose condition was false),
            // discard every non-directive line.
            if self.skipping() {
                has_reported_file = false;
                continue;
            }

            // A `////` line (four or more slashes, nothing else) opens a
            // comment block. Its content is raw, so it is emitted
            // verbatim and no directive within it is processed
            // until the matching closing delimiter. See issue #810.
            if is_comment_block_delimiter(line.data()) {
                comment_block_delimiter = Some(line.data().to_owned());

                // A `////` block is self-identifying, so it consumes any
                // pending `[comment]` style; clearing it keeps
                // the block that follows this one independent.
                comment_style_pending = false;
                self.emit_line(
                    line.data(),
                    file_name,
                    source_line_number,
                    content_fidelity,
                    &mut has_reported_file,
                );
                continue;
            }

            // With a `[comment]` block style pending, classify the block it
            // introduces. An open block (`--`) is a comment block, raw up to
            // the closing `--`; otherwise the block is a comment
            // paragraph, whose lines after the first are raw (see
            // above). Further block metadata (a title `.text`, an
            // anchor or attribute list `[…]`) may sit between the
            // `[comment]` line and the block it styles; the pending
            // style holds across it until the block itself is reached.
            if comment_style_pending {
                if line.data() == "--" {
                    comment_block_delimiter = Some("--".to_owned());
                    comment_style_pending = false;
                    self.emit_line(
                        line.data(),
                        file_name,
                        source_line_number,
                        content_fidelity,
                        &mut has_reported_file,
                    );
                    continue;
                }

                if !is_block_metadata_line(line.data()) {
                    // The block's content begins here. The first line of a
                    // comment paragraph is processed as usual (falling through
                    // below); only its subsequent lines are raw. NOTE: if that
                    // first line is itself an `include::` directive, the merged
                    // content is preprocessed with fresh comment state, so a
                    // directive on its own subsequent lines is still evaluated.
                    // That case (an include on the very first line of a comment
                    // paragraph) is an accepted limitation of preprocessing in
                    // a separate pass.
                    if !line.data().is_empty() {
                        in_comment_paragraph = true;
                    }
                    comment_style_pending = false;
                }
            }

            // A block attribute list sets or replaces the pending block style:
            // `[comment]` marks the upcoming block a comment, another
            // positional style (`[source]`, …) overrides it, and a
            // bracketed line without a positional style (an anchor
            // `[[id]]`, a shorthand- or named-only list) leaves the
            // pending style unchanged.
            if let Some(is_comment) = self.attrlist_block_style_is_comment(line.data()) {
                comment_style_pending = is_comment;
            }

            if line.starts_with("include::")
                && let Some(caps) = INCLUDE_DIRECTIVE.captures(line.data())
            {
                self.process_include_directive(
                    &caps,
                    line.data(),
                    file_name,
                    source_line_number,
                    content_fidelity,
                    &mut has_reported_file,
                );
                continue;
            }

            // The line is noted before an attribute entry on it is applied, so
            // its value sees what the header has assigned by then.
            self.note_header_line(line.data());

            if self.can_have_attribute
                && line.starts_with(':')
                && (line.ends_with(':') || line.contains(": "))
                && let Some(attr) = Attribute::parse(original_source, self.parser)
            {
                // Process attribute entries so they're available for include
                // directives. NOTE: We ignore warnings here
                // since this is a quick pass through the content.
                // Later, `Block::parse` will see the same warnings, if they
                // occur, and will actually record them.
                self.record_origin(
                    file_name,
                    source_line_number,
                    content_fidelity,
                    &mut has_reported_file,
                );

                let mut warnings: Vec<Warning> = vec![];
                self.parser
                    .set_attribute_from_body(&attr.item, &mut warnings);

                self.output.push_str(attr.item.span().data());
                self.output.push('\n');

                self.output_line_number += attr
                    .item
                    .span()
                    .data()
                    .as_bytes()
                    .iter()
                    .filter(|&&b| b == b'\n')
                    .count()
                    + 1;

                source_span = attr.after;
            } else {
                // If none of the above apply, add the line to output.
                //
                // An escaped include directive (e.g. `\include::foo[]`) is not
                // processed. The leading backslash is removed and the remainder
                // is emitted literally, matching Asciidoctor.
                // The backslash is only removed when what
                // follows is actually an include directive; a
                // backslash followed by anything else is left untouched.
                let escaped_include = line.starts_with("\\include::")
                    && INCLUDE_DIRECTIVE.is_match(&line.data()[1..]);

                let line_text = if escaped_include {
                    &line.data()[1..]
                } else {
                    line.data()
                };

                // Stripping the leading backslash shifts the columns, so an
                // escaped include is no longer verbatim.
                let fidelity = if escaped_include {
                    Fidelity::Transformed(Transform::Rewritten)
                } else {
                    content_fidelity
                };

                self.emit_line(
                    line_text,
                    file_name,
                    source_line_number,
                    fidelity,
                    &mut has_reported_file,
                );
            }
        }

        self.include_depth -= 1;
    }

    /// Process an `include::` directive line: resolve its target through the
    /// configured include file handler (honoring the safe mode, the URI-read
    /// permission, and the include-depth limits) and merge the resulting
    /// content, or record the appropriate diagnostic. Extracted from the main
    /// preprocessing loop so it can be shared with a single-line conditional
    /// whose bracketed body is itself an include directive (see
    /// [`process_single_line_content`]).
    ///
    /// `line_data` is the directive line as written (the raw source line for a
    /// top-level include, or the bracketed body for a single-line conditional);
    /// `caps` are its [`INCLUDE_DIRECTIVE`] captures.
    ///
    /// [`process_single_line_content`]: Self::process_single_line_content
    fn process_include_directive(
        &mut self,
        caps: &Captures<'_>,
        line_data: &str,
        file_name: Option<&str>,
        source_line_number: usize,
        content_fidelity: Fidelity,
        has_reported_file: &mut bool,
    ) {
        // The target sees what the document header has assigned by now.
        self.update_header_values();

        // Asciidoctor substitutes attributes into an include target
        // using the `attribute-missing` policy in effect, except that
        // `warn` is mapped to `drop-line`: a warning here names the
        // whole directive, not the individual reference. Under either
        // of those policies a reference to a missing attribute empties
        // the entire target, and the directive is dropped before the
        // include file handler is ever consulted. See issue #776.
        let attribute_missing = AttributeMissing::from_parser(self.parser);

        let missing_policy = match attribute_missing {
            AttributeMissing::Skip => MissingAttribute::KeepLiteral,
            AttributeMissing::Drop => MissingAttribute::Drop,
            AttributeMissing::DropLine | AttributeMissing::Warn => MissingAttribute::DropLine,
        };

        let (target, missing_reference) =
            self.substitute_attributes_tracking(&caps[1], missing_policy);

        if missing_reference
            && matches!(
                attribute_missing,
                AttributeMissing::DropLine | AttributeMissing::Warn
            )
        {
            // Under `drop-line` (and for an include marked
            // `opts=optional`) the directive line is removed with no
            // replacement text, and only an info-level diagnostic is
            // recorded, as in Asciidoctor.
            let dropped_line_warning = if attribute_missing == AttributeMissing::DropLine {
                Some(WarningKind::IncludeLineDroppedDueToMissingAttribute {
                    directive: line_data.to_owned(),
                })
            } else if parse_attrlist(caps, self.parser).has_formal_option("optional") {
                Some(WarningKind::OptionalIncludeDroppedDueToMissingAttribute {
                    directive: line_data.to_owned(),
                })
            } else {
                None
            };

            if let Some(warning) = dropped_line_warning {
                self.drop_include_line(warning, file_name, source_line_number, has_reported_file);
                return;
            }

            // Under `warn` the directive is replaced by an "Unresolved
            // directive" message, as it is for a target that could not
            // be resolved, and a warning naming the whole directive is
            // recorded.
            self.emit_unresolved_directive(
                line_data,
                WarningKind::IncludeDroppedDueToMissingAttribute {
                    directive: line_data.to_owned(),
                },
                file_name,
                source_line_number,
                has_reported_file,
            );

            return;
        }

        if self.parser.safe >= SafeMode::Secure {
            // The include directive is disabled at `SafeMode::Secure`
            // and above (the default): rather than embed the contents of
            // an arbitrary file, the directive is converted to a link to
            // its target, matching Asciidoctor. The include file handler
            // is never consulted in this case.
            self.emit_include_link(&target, file_name, source_line_number, has_reported_file);
            return;
        }

        // `max-include-depth=0` disables the include directive
        // entirely: the directive line is left in the output verbatim,
        // with no diagnostic, and the include file handler is never
        // consulted (matching Asciidoctor).
        let Some(max_depth) = self.max_include_depth else {
            self.emit_line(
                line_data,
                file_name,
                source_line_number,
                content_fidelity,
                has_reported_file,
            );
            return;
        };

        // When the file containing the directive already sits at the
        // maximum include depth, the directive is likewise left
        // verbatim, and a "maximum include depth exceeded" error is
        // recorded at the directive's own file and line (matching
        // Asciidoctor). `include_depth` counts the current file as 1,
        // so the containing file's depth — which the limit is compared
        // against — is `include_depth - 1`, making the depth-exceeded
        // condition `include_depth - 1 >= curr`, i.e.:
        if self.include_depth > max_depth.curr {
            self.warnings.push(DeferredWarning {
                offset: self.output.len(),
                len: line_data.len(),
                warning: WarningKind::MaxIncludeDepthExceeded {
                    limit: max_depth.rel,
                },
                origin: None,
            });

            self.emit_line(
                line_data,
                file_name,
                source_line_number,
                content_fidelity,
                has_reported_file,
            );
            return;
        }

        let attrlist = parse_attrlist(caps, self.parser);

        // A URI target is only fetched when the URI read permission has
        // been granted (`allow-uri-read`). This is disabled by default,
        // so a URI include that is not permitted is not fetched; instead
        // the directive is converted to a `link:` macro to its target —
        // the same rewrite applied at `SafeMode::Secure` above — and no
        // warning is recorded (matching Asciidoctor). See
        // `include-uri.adoc`.
        if is_uri(&target) && !self.parser.is_attribute_set("allow-uri-read") {
            self.emit_include_link(&target, file_name, source_line_number, has_reported_file);
            return;
        }

        // The file name to record for the included content: the target
        // combined with the directory of the file containing this
        // directive, so a further-nested include inside it — and any
        // diagnostic or `SourceMap` entry attached to its content —
        // resolves against the right directory rather than just the
        // target as written here. See `nested_file_name`.
        //
        // A directive written directly in the primary document is
        // joined against `None` rather than `file_name`: there,
        // `file_name` is the primary document's own name, which may
        // carry a directory (or be a full filesystem path) that has
        // nothing to do with how the target was written. Folding it
        // in would record an absolute path in the `SourceMap` instead
        // of the target as written/joined relative to the primary
        // document, unlike Asciidoctor's own sourcemap. See
        // `nested_file_name`'s doc comment: `container` is `None` for
        // the primary document.
        //
        // This is *not* simply `include_depth == 1`: a table cell
        // that itself came from an included file is preprocessed in
        // its own top-level (depth 1) pass — see the `include::`
        // handling in `blocks::table` — with that file's own
        // (already directory-joined) name as `file_name`, and a
        // directive directly in such a cell must still resolve
        // against *that* directory, not `None`. `included` tells the
        // two cases apart.
        let container = file_name.filter(|_| self.included);
        let nested_name = nested_file_name(container, &target);

        // An AsciiDoc include that is already being expanded further up the
        // include path, with the same attribute list, would only expand the
        // same content again, once per level, until `max-include-depth`
        // stopped it. Refuse it here instead. A non-AsciiDoc include is merged
        // verbatim and so cannot recurse.
        //
        // The key uses the attribute list *after* attribute substitution, as
        // the include is resolved: `tag={part}` selects a different region
        // once the included content changes `part`, so it is not a repeat.
        let include_key = is_asciidoc_file(&target)
            .then(|| (nested_name.clone(), attrlist.source_text().to_owned()));

        // Once the document's include budget is spent, no further include is
        // expanded. The warning was recorded when the limit was reached.
        let mut budget = self.parser.include_budget.get();

        if budget.exhausted {
            self.refuse_include(
                None,
                line_data,
                file_name,
                source_line_number,
                content_fidelity,
                has_reported_file,
            );

            return;
        }

        if let Some(key) = &include_key
            && self.include_path.contains(key)
        {
            self.refuse_include(
                Some(WarningKind::RecursiveInclude {
                    target: nested_name,
                }),
                line_data,
                file_name,
                source_line_number,
                content_fidelity,
                has_reported_file,
            );

            return;
        }

        // Each call to the include file handler spends one unit of the
        // document's `max-include-count` budget, whatever its outcome.
        if let Some(max) = self.max_include_count
            && budget.count >= max
        {
            budget.exhausted = true;
            self.parser.include_budget.set(budget);

            self.refuse_include(
                Some(WarningKind::MaxIncludeCountExceeded { limit: max }),
                line_data,
                file_name,
                source_line_number,
                content_fidelity,
                has_reported_file,
            );

            return;
        }

        budget.count += 1;
        self.parser.include_budget.set(budget);

        let remaining_include_size = self
            .max_include_size
            .map(|max| max.saturating_sub(budget.size));

        // Ask the handler to resolve the target. With no handler
        // configured, the target is treated as not found. The failure
        // reason (`NotFound`, `NotReadable`, or `NotDecodable`) selects
        // the warning recorded below, mirroring Asciidoctor's distinct
        // `include file not found`, `include file not readable`, and
        // `invalid byte sequence in UTF-8` messages.
        let resolution =
            self.parser
                .include_file_handler
                .as_ref()
                .map_or(IncludeResolution::NotFound, |ifh| {
                    ifh.resolve_target(&IncludeContext::new(
                        file_name,
                        self.included,
                        &target,
                        &attrlist,
                        remaining_include_size,
                        self.parser,
                    ))
                });

        // Matched exhaustively (no catch-all) on purpose: although
        // `IncludeResolution` is `non_exhaustive` for downstream crates,
        // within this crate a new reason must be handled here
        // deliberately — with its own warning — rather than silently
        // collapsing into "not found". Each failure reason carries two
        // `WarningKind` constructors, for an include that must resolve and
        // for an optional one. One of them builds the warning below, once
        // the target is available to move in. Those paired with `Found` are
        // never used.
        type FailureWarning = fn(String) -> WarningKind;

        const NOT_FOUND: (FailureWarning, FailureWarning) = (
            |target| WarningKind::IncludeFileNotFound { target },
            |target| WarningKind::OptionalIncludeFileNotFound { target },
        );

        const NOT_READABLE: (FailureWarning, FailureWarning) = (
            |target| WarningKind::IncludeFileNotReadable { target },
            |target| WarningKind::OptionalIncludeFileNotReadable { target },
        );

        const NOT_DECODABLE: (FailureWarning, FailureWarning) = (
            |target| WarningKind::IncludeFileNotDecodable { target },
            |target| WarningKind::OptionalIncludeFileNotDecodable { target },
        );

        // Asciidoctor takes any target that begins with a scheme for a URI, so
        // `example$source.adoc` in the Antora form
        // `verbatim:example$source.adoc` becomes a link too. The handler is
        // asked first for such a target, because it may know what the scheme
        // stands for.
        if resolution == IncludeResolution::NotFound
            && is_uri_ish(&target)
            && !self.parser.is_attribute_set("allow-uri-read")
        {
            self.emit_include_link(&target, file_name, source_line_number, has_reported_file);
            return;
        }

        let (include_content, (failure_warning, optional_failure_warning)) = match resolution {
            IncludeResolution::Found(content) => (Some(content), NOT_FOUND),

            IncludeResolution::NotReadable => (None, NOT_READABLE),

            IncludeResolution::NotDecodable => (None, NOT_DECODABLE),

            IncludeResolution::NotFound => (None, NOT_FOUND),

            // The handler did not read the file because it is over the size
            // limit, so refuse the include just as if it had.
            IncludeResolution::TooLarge => {
                if let Some(max) = self.max_include_size {
                    self.refuse_oversized_include(
                        max,
                        line_data,
                        file_name,
                        source_line_number,
                        content_fidelity,
                        has_reported_file,
                    );

                    return;
                }

                // With no limit in effect, there is none to report.
                (None, NOT_READABLE)
            }
        };

        if let Some(include_content) = include_content {
            // Apply `lines`/`tag(s)` selection and `indent` normalization
            // to the raw included content before it is merged, matching
            // Asciidoctor. Any nested include/conditional directives in an
            // AsciiDoc include are therefore interpreted only on the
            // selected, re-indented lines.
            let (selected, tag_diagnostics) =
                select_included_lines(include_content.content(), &attrlist);

            // An AsciiDoc include is normalized like the primary document:
            // every line loses its trailing whitespace before anything else
            // reads it (see [`trim_trailing_whitespace_per_line`]). Any other
            // file is merged as written, trailing whitespace included, as
            // Asciidoctor only removes the line endings of a non-AsciiDoc
            // include. This happens before `indent` normalization, so a line
            // holding nothing but whitespace counts as empty when the block
            // indent is measured, as in Asciidoctor.
            let selected = if include_key.is_some() {
                match trim_trailing_whitespace_per_line(&selected) {
                    Cow::Borrowed(_) => selected,
                    Cow::Owned(trimmed) => trimmed,
                }
            } else {
                selected
            };

            let (selected, nested_reindent, clamped_widths) =
                reindent_included_lines(selected, &attrlist, self.parser);

            // Merging this content must not take the document's included
            // content past `max-include-size`.
            let mut budget = self.parser.include_budget.get();
            let size = budget.size.saturating_add(selected.len());

            if let Some(max) = self.max_include_size
                && size > max
            {
                self.refuse_oversized_include(
                    max,
                    line_data,
                    file_name,
                    source_line_number,
                    content_fidelity,
                    has_reported_file,
                );

                return;
            }

            budget.size = size;
            self.parser.include_budget.set(budget);

            // A malformed or unmatched tag directive (or a requested tag
            // that was never found) is reported against the include
            // directive's own cursor.
            self.emit_tag_filter_warnings(&tag_diagnostics, file_name, source_line_number);

            // So is an `indent` or `tabsize` width that had to be clamped.
            for warning in clamped_widths {
                self.warnings.push(DeferredWarning {
                    offset: self.output.len(),
                    len: 0,
                    warning,
                    origin: Some(self.source_line(file_name, source_line_number)),
                });
            }

            // The parser only handles UTF-8 content, so an `encoding`
            // attribute requesting any other encoding cannot be honored
            // by the parser itself; record a warning (emitted below, once
            // the offset of the included content is known). See
            // `include.adoc`. A handler that transcodes the content to
            // UTF-8 itself signals this via `IncludeContent::transcoded`,
            // in which case the encoding has been honored and no warning
            // is recorded. See
            // https://github.com/asciidoc-rs/asciidoc-parser/issues/611.
            let non_utf8_encoding = (!include_content.encoding_handled())
                .then(|| {
                    attrlist
                        .named_attribute("encoding")
                        .map(|a| a.value())
                        .filter(|v| !is_utf8_encoding(v))
                })
                .flatten();

            // `leveloffset` wraps the included content in `:leveloffset:`
            // attribute entries: the offset is applied to the included
            // content and reset afterward (see
            // `include-with-leveloffset.adoc`). The running `leveloffset`
            // document attribute is applied to section levels during
            // parsing (see `SectionBlock::parse` and
            // `Parser::level_offset`), so this wrapping shifts the
            // effective heading levels of the included content.
            let leveloffset = attrlist
                .named_attribute("leveloffset")
                .map(|a| a.value())
                .filter(|v| !v.is_empty());

            // Capture the restore value *before* processing the include:
            // an included AsciiDoc file may itself set `:leveloffset:`,
            // which would mutate the running attribute state, so reading it
            // afterward would restore the included file's value rather than
            // the one in effect before the include.
            let restore_leveloffset = leveloffset.map(|offset| {
                let restore = match &*self.parser.attribute_value("leveloffset") {
                    InterpretedValue::Value(v) if !v.is_empty() => {
                        format!(":leveloffset: {v}")
                    }
                    _ => ":leveloffset!:".to_string(),
                };
                let wrapper = Fidelity::Synthetic(Transform::LevelOffsetWrapper);
                self.emit_level_offset_entry(
                    &format!(":leveloffset: {offset}"),
                    file_name,
                    source_line_number,
                    has_reported_file,
                );
                self.emit_line(
                    "",
                    file_name,
                    source_line_number,
                    wrapper,
                    has_reported_file,
                );
                restore
            });

            let content_start = self.output.len();

            if let Some(include_key) = include_key {
                // Register the included AsciiDoc file so an
                // inter-document cross reference whose target names it
                // can later collapse to a same-document reference (its
                // anchors are now part of this document). A `lines` or
                // partial `tag(s)` selection records a *partial* include,
                // which does not collapse the reference. A file
                // included both fully and partially resolves to full;
                // that merge is applied by
                // [`Catalog::register_include`] when these entries are
                // replayed into the catalog.
                //
                // Only a directive written in the *outermost* document
                // (depth 1) is recorded: its target is already in the
                // coordinate system an inter-document xref target uses.
                // A nested include's target is relative to the file
                // containing it, so registering it as written could
                // collide with — and falsely collapse — a root-relative
                // xref that names a different file. A nested include is
                // therefore not recorded at all: an xref to it keeps
                // its ordinary inter-document destination.
                //
                // [`Catalog::register_include`]: crate::document::Catalog::register_include
                if self.include_depth == 1 {
                    let full = is_full_include(&attrlist);
                    self.includes
                        .push((include_catalog_key(&target).to_string(), full));
                }

                // The directive's `depth` attribute lowers the maximum
                // include depth while the included file (and anything
                // it includes) is processed; the previous limit is
                // restored once the include has been merged. A positive
                // value permits that many more levels below the
                // included file, clamped to the absolute
                // `max-include-depth` limit; zero (or a value that
                // coerces to zero) permits none. `include_depth` here
                // is the containing file's depth plus one — i.e. the
                // depth of the included file itself.
                let saved_max_depth = self.max_include_depth;

                if let Some(depth_attr) = attrlist.named_attribute("depth")
                    && let Some(max_depth) = self.max_include_depth.as_mut()
                {
                    let rel = ruby_to_i(depth_attr.value());
                    if rel > 0 {
                        // A request too large for `usize` (possible on
                        // 32-bit targets) saturates rather than
                        // wrapping into a restrictive value; the clamp
                        // below then reduces it to the absolute limit.
                        let mut rel = usize::try_from(rel).unwrap_or(usize::MAX);
                        let mut curr = self.include_depth.saturating_add(rel);
                        if curr > max_depth.abs {
                            curr = max_depth.abs;
                            rel = max_depth.abs;
                        }
                        max_depth.curr = curr;
                        max_depth.rel = rel;
                    } else {
                        max_depth.curr = self.include_depth;
                        max_depth.rel = 0;
                    }
                }

                // AsciiDoc files are run through the preprocessor, so the
                // include (and other) directives they contain are
                // interpreted.
                self.include_path.push(include_key);
                let outer_included = std::mem::replace(&mut self.included, true);
                self.process_adoc_include(&selected, Some(&nested_name), &nested_reindent);
                self.included = outer_included;
                self.include_path.pop();

                self.max_include_depth = saved_max_depth;
            } else {
                // Non-AsciiDoc files are merged verbatim; the preprocessor
                // does not interpret any AsciiDoc directives within them
                // (matching Asciidoctor).
                let outer_included = std::mem::replace(&mut self.included, true);
                self.process_nonadoc_include(&selected, Some(&nested_name), &nested_reindent);
                self.included = outer_included;
            }

            if let Some(encoding) = non_utf8_encoding {
                // Point the warning at the first line of the included
                // content (the directive line itself is not present in the
                // output once it has been expanded).
                let len = self.output[content_start..]
                    .find('\n')
                    .unwrap_or(self.output.len() - content_start);
                self.warnings.push(DeferredWarning {
                    offset: content_start,
                    len,
                    warning: WarningKind::NonUtf8IncludeEncoding {
                        encoding: encoding.to_string(),
                    },
                    origin: None,
                });
            }

            if let Some(restore) = restore_leveloffset {
                // Reset the level offset to whatever was in effect before
                // the include (unset unless a `:leveloffset:` was active).
                let wrapper = Fidelity::Synthetic(Transform::LevelOffsetWrapper);
                self.emit_line(
                    "",
                    file_name,
                    source_line_number,
                    wrapper,
                    has_reported_file,
                );
                self.emit_level_offset_entry(
                    &restore,
                    file_name,
                    source_line_number,
                    has_reported_file,
                );
            }

            // Re-report the including file if there's more content.
            *has_reported_file = false;
        } else if attrlist.has_formal_option("optional") {
            // `opts=optional`: a target that can't be resolved is dropped
            // with no "Unresolved directive" text, and only an info-level
            // diagnostic is recorded (matching Asciidoctor).
            self.drop_include_line(
                optional_failure_warning(target),
                file_name,
                source_line_number,
                has_reported_file,
            );
        } else {
            // The target could not be resolved. Replace the directive with
            // an "Unresolved directive" message and record a warning. A
            // file that exists but can't be read (or can't be decoded as
            // UTF-8) is reported distinctly from a missing one, matching
            // Asciidoctor.
            let warning = failure_warning(target);

            self.emit_unresolved_directive(
                line_data,
                warning,
                file_name,
                source_line_number,
                has_reported_file,
            );
        }
    }

    /// Merge the content of a non-AsciiDoc include verbatim.
    ///
    /// Unlike [`process_adoc_include`], the content is not scanned for
    /// preprocessor directives (nested includes, attribute entries, etc.); it
    /// is inserted as-is, subject only to the line-ending normalization
    /// that [`Span::take_line`] already performs. This mirrors how
    /// Asciidoctor treats files that are not recognized as AsciiDoc.
    ///
    /// [`process_adoc_include`]: Self::process_adoc_include
    /// Leaves an include directive that will not be expanded in the output
    /// verbatim, recording `warning` (if any) at the directive's own line.
    fn refuse_include(
        &mut self,
        warning: Option<WarningKind>,
        line_data: &str,
        file_name: Option<&str>,
        source_line_number: usize,
        content_fidelity: Fidelity,
        has_reported_file: &mut bool,
    ) {
        if let Some(warning) = warning {
            self.warnings.push(DeferredWarning {
                offset: self.output.len(),
                len: line_data.len(),
                warning,
                origin: None,
            });
        }

        self.emit_line(
            line_data,
            file_name,
            source_line_number,
            content_fidelity,
            has_reported_file,
        );
    }

    /// Refuses an include that would take the document's included content past
    /// `limit`, the `max-include-size` in effect, and marks the document's
    /// include budget as exhausted.
    fn refuse_oversized_include(
        &mut self,
        limit: usize,
        line_data: &str,
        file_name: Option<&str>,
        source_line_number: usize,
        content_fidelity: Fidelity,
        has_reported_file: &mut bool,
    ) {
        let mut budget = self.parser.include_budget.get();
        budget.exhausted = true;
        self.parser.include_budget.set(budget);

        self.refuse_include(
            Some(WarningKind::MaxIncludeSizeExceeded { limit }),
            line_data,
            file_name,
            source_line_number,
            content_fidelity,
            has_reported_file,
        );
    }

    /// Emit one of the `:leveloffset:` entries that wrap an include with a
    /// `leveloffset` attribute, and apply it as the main loop applies an
    /// attribute entry, as the document's parser will once it reads the entry
    /// (as Asciidoctor's does). So the offset that this pass holds follows the
    /// output: a nested include restores the offset of the include around it,
    /// and the document header sees the same offset here as [`Header`] does
    /// over the output.
    ///
    /// Directly below a line of a paragraph, the entry is a line of the
    /// paragraph instead, and is not applied.
    fn emit_level_offset_entry(
        &mut self,
        entry: &str,
        file_name: Option<&str>,
        source_line_number: usize,
        has_reported_file: &mut bool,
    ) {
        let can_have_attribute = self.can_have_attribute;

        self.emit_line(
            entry,
            file_name,
            source_line_number,
            Fidelity::Synthetic(Transform::LevelOffsetWrapper),
            has_reported_file,
        );

        if can_have_attribute && let Some(attr) = Attribute::parse(Span::new(entry), self.parser) {
            self.parser.set_attribute_from_body(&attr.item, &mut vec![]);

            // As below any attribute entry, the next line can be one too.
            self.can_have_attribute = true;
        }
    }

    fn process_nonadoc_include(
        &mut self,
        source: &str,
        file_name: Option<&str>,
        reindented: &Reindented,
    ) {
        let mut source_span = Span::new(source);
        let mut has_reported_file = false;
        let mut comment_block_delimiter: Option<&str> = None;

        while !source_span.is_empty() {
            let MatchedItem { item: line, after } = source_span.take_line();
            source_span = after;

            self.record_origin(
                file_name,
                line.line(),
                reindented.fidelity_for(line.line()),
                &mut has_reported_file,
            );

            // As in an AsciiDoc include, the lines inside a comment block are
            // not lines of the document header: the block's opening delimiter
            // stands for the whole block there.
            if let Some(delimiter) = comment_block_delimiter {
                if line.data() == delimiter {
                    comment_block_delimiter = None;
                }
            } else {
                if is_comment_block_delimiter(line.data()) {
                    comment_block_delimiter = Some(line.data());
                }

                self.note_header_line(line.data());
                self.note_body_line(line.data());
            }

            if line.is_empty() {
                self.in_document_header = false;
                self.can_have_attribute = true;
            } else if !self.in_document_header {
                self.can_have_attribute = false;
            }

            self.output_line_number += 1;
            self.output.push_str(line.data());
            self.output.push('\n');
        }
    }

    /// Determine how a block attribute-list line affects the pending block
    /// style, for tracking a `[comment]` style across a block's metadata.
    ///
    /// Returns `Some(true)` when `line` is an attribute list whose positional
    /// block style is `comment`, `Some(false)` when it sets some other
    /// positional style (which overrides an earlier `[comment]`), and `None`
    /// when it is not a style-setting line — a block title, an anchor
    /// (`[[id]]`), a shorthand- or named-only attribute list, or any
    /// non-attribute-list line — so the pending style is left unchanged.
    fn attrlist_block_style_is_comment(&self, line: &str) -> Option<bool> {
        // Only a bracketed attribute list carries a positional block style.
        let inner = line.strip_prefix('[')?.strip_suffix(']')?;

        // A block anchor (`[[id]]`) is not a style.
        if inner.starts_with('[') {
            return None;
        }

        let attrlist = Attrlist::parse(Span::new(inner), self.parser, AttrlistContext::Block)
            .item
            .item;

        attrlist.block_style().map(|style| style == "comment")
    }

    /// Apply attribute substitution to a string, replacing {attribute-name}
    /// patterns with their corresponding values from the parser. A reference to
    /// an unset attribute is handled per `missing`.
    fn substitute_attributes(&self, input: &str, missing: MissingAttribute) -> String {
        self.substitute_attributes_tracking(input, missing).0
    }

    /// Apply attribute substitution as [`substitute_attributes`] does, also
    /// reporting whether a (non-escaped) reference to an unset attribute was
    /// found. In [`MissingAttribute::DropLine`] mode the substituted text is
    /// meaningless once that flag is set — the caller drops the line it came
    /// from.
    ///
    /// [`substitute_attributes`]: Self::substitute_attributes
    fn substitute_attributes_tracking(
        &self,
        input: &str,
        missing: MissingAttribute,
    ) -> (String, bool) {
        if !input.contains('{') {
            return (input.to_string(), false);
        }

        #[derive(Debug)]
        struct AttributeReplacer<'p> {
            parser: &'p Parser,
            missing: MissingAttribute,

            /// Set to `true` when a (non-escaped) reference to an unset
            /// attribute is encountered.
            missing_reference: bool,
        }

        impl Replacer for AttributeReplacer<'_> {
            fn replace_append(&mut self, caps: &regex::Captures<'_>, dest: &mut String) {
                let attr_name = &caps[2];

                // A backslash immediately before the opening brace (`\{id}`) or
                // before the closing brace (`{id\}`) — or both, as in `\{id\}`
                // — escapes the reference: it is emitted
                // literally with the escaping backslash(es)
                // removed, whether or not the attribute is set.
                // This mirrors the content-substitution path and
                // Asciidoctor's `sub_attributes`, which returns `{#{name}}`
                // when either its leading or trailing backslash
                // capture is present (see issue #667).
                if caps.get(1).is_some() || caps.get(3).is_some() {
                    dest.push('{');
                    dest.push_str(attr_name);
                    dest.push('}');
                    return;
                }

                // Resolve case-insensitively: attribute names are stored
                // lower-cased, so the lookup name is folded the same way (see
                // the content-substitution path in
                // `content::substitution_step` and Asciidoctor'
                // s `key = $2.downcase`).
                let lookup_name = attribute_lookup_name(attr_name);

                if !self.parser.has_attribute(&lookup_name) {
                    self.missing_reference = true;

                    if matches!(self.missing, MissingAttribute::KeepLiteral) {
                        dest.push_str(&caps[0]);
                    }
                    return;
                }

                if let InterpretedValue::Value(value) = &*self.parser.attribute_value(&lookup_name)
                {
                    dest.push_str(value.as_ref());
                }
            }
        }

        let result: Cow<'_, str> = input.into();

        let mut replacer = AttributeReplacer {
            parser: self.parser,
            missing,
            missing_reference: false,
        };

        let replaced = ATTRIBUTE_REFERENCE.replace_all(&result, replacer.by_ref());

        let text = match replaced {
            Cow::Owned(new_result) => new_result,
            Cow::Borrowed(_) => input.to_string(),
        };

        (text, replacer.missing_reference)
    }

    /// Anchor the current output line in the source map, if needed.
    ///
    /// A new segment is appended when the origin has not yet been reported
    /// since the last re-anchor (`has_reported_file` is `false`), or when
    /// `fidelity` differs from the previously appended segment's — so a run
    /// of verbatim lines interrupted by a transformed one splits into
    /// separate segments and each carries its own [`Fidelity`]. Otherwise
    /// the current run continues and nothing is appended.
    fn record_origin(
        &mut self,
        file_name: Option<&str>,
        source_line_number: usize,
        fidelity: Fidelity,
        has_reported_file: &mut bool,
    ) {
        if *has_reported_file && self.current_fidelity == fidelity {
            return;
        }

        *has_reported_file = true;
        self.current_fidelity = fidelity;
        self.source_map.append(
            self.output_line_number,
            file_name,
            self.included,
            source_line_number,
            fidelity,
        );
    }

    /// Returns the location of line `line` of the file being processed, whose
    /// name is `file_name`.
    fn source_line(&self, file_name: Option<&str>, line: usize) -> SourceLine {
        SourceLine {
            file: to_owned(file_name),
            line,
            included: self.included,
        }
    }

    /// Emit a single line of text to the output, updating the source map and
    /// document-header tracking state exactly as the plain-line branch of
    /// [`process_adoc_include`] does. `fidelity` records how `text` relates to
    /// its origin line (see [`record_origin`]).
    ///
    /// [`process_adoc_include`]: Self::process_adoc_include
    /// [`record_origin`]: Self::record_origin
    fn emit_line(
        &mut self,
        text: &str,
        file_name: Option<&str>,
        source_line_number: usize,
        fidelity: Fidelity,
        has_reported_file: &mut bool,
    ) {
        self.note_header_line(text);
        self.note_body_line(text);
        self.push_line(
            text,
            file_name,
            source_line_number,
            fidelity,
            has_reported_file,
        );
    }

    /// Emit a line as [`emit_line`] does, but leave it out of the document
    /// header that [`HeaderTracker`] follows: a line inside a comment block.
    ///
    /// [`emit_line`]: Self::emit_line
    fn push_line(
        &mut self,
        text: &str,
        file_name: Option<&str>,
        source_line_number: usize,
        fidelity: Fidelity,
        has_reported_file: &mut bool,
    ) {
        self.record_origin(file_name, source_line_number, fidelity, has_reported_file);

        if text.is_empty() {
            self.in_document_header = false;
            self.can_have_attribute = true;
        } else if !self.in_document_header {
            self.can_have_attribute = false;
        }

        self.output_line_number += 1;
        self.output.push_str(text);
        self.output.push('\n');
    }

    /// Replace an include directive with a link to its target, as Asciidoctor
    /// does for an include that it may not read.
    fn emit_include_link(
        &mut self,
        target: &str,
        file_name: Option<&str>,
        source_line_number: usize,
        has_reported_file: &mut bool,
    ) {
        self.record_origin(
            file_name,
            source_line_number,
            Fidelity::Synthetic(Transform::SecureLinkRewrite),
            has_reported_file,
        );

        // A target containing a space would break the link macro, so it is
        // wrapped in a `pass:c[…]` macro (matching Asciidoctor).
        let replacement = if target.contains(' ') {
            format!("link:pass:c[{target}][role=include]")
        } else {
            format!("link:{target}[role=include]")
        };

        self.note_header_line(&replacement);
        self.note_body_line(&replacement);
        self.output_line_number += 1;
        self.output.push_str(&replacement);
        self.output.push('\n');
    }

    /// Replace an include directive that could not be resolved with an
    /// "Unresolved directive" message (as Asciidoctor does) and record
    /// `warning` pointing at that message. The warning is located by byte
    /// offset because the output it refers to is not yet owned;
    /// `Document::parse` reconstitutes it into a spanned [`Warning`].
    ///
    /// [`Warning`]: crate::warnings::Warning
    fn emit_unresolved_directive(
        &mut self,
        directive_line: &str,
        warning: WarningKind,
        file_name: Option<&str>,
        source_line_number: usize,
        has_reported_file: &mut bool,
    ) {
        self.record_origin(
            file_name,
            source_line_number,
            Fidelity::Synthetic(Transform::UnresolvedDirective),
            has_reported_file,
        );

        let replacement = format!(
            "Unresolved directive in {file_name} - {directive_line}",
            file_name = file_name.unwrap_or("(root file)"),
        );

        self.warnings.push(DeferredWarning {
            offset: self.output.len(),
            len: replacement.len(),
            warning,
            origin: None,
        });

        self.note_header_line(&replacement);
        self.note_body_line(&replacement);
        self.output_line_number += 1;
        self.output.push_str(&replacement);
        self.output.push('\n');
    }

    /// Process a conditional preprocessor directive (`ifdef`, `ifndef`,
    /// `ifeval`, or `endif`).
    ///
    /// `keyword` is the directive name, `target` is the text before the `[`
    /// (attribute expression for `ifdef`/`ifndef`, empty for `ifeval`), and
    /// `content` is the text inside the brackets (single-line content for
    /// `ifdef`/`ifndef`, the expression for `ifeval`).
    ///
    /// See the [conditionals] documentation.
    ///
    /// [conditionals]: https://docs.asciidoctor.org/asciidoc/latest/directives/conditionals/
    fn process_conditional_directive(
        &mut self,
        keyword: &str,
        target: &str,
        content: &str,
        file_name: Option<&str>,
        source_line_number: usize,
        has_reported_file: &mut bool,
    ) {
        let already_skipping = self.skipping();

        if keyword == "endif" {
            // `endif::[]` closes the most recently opened conditional;
            // `endif::name[]` must match that conditional's target. An `endif`
            // with non-empty brackets (e.g. `endif::name[text]`) is malformed
            // and closes nothing; a mismatched or unmatched `endif` likewise
            // closes nothing. Asciidoctor logs an error in each case (but stays
            // silent while an enclosing conditional is already skipping — the
            // stray `endif` is just discarded along with the skipped region).
            if !content.is_empty() {
                if !already_skipping {
                    self.emit_no_output_warning(
                        WarningKind::MalformedConditionalDirective {
                            reason: "text not permitted".to_owned(),
                            directive: directive_text(keyword, target, content),
                        },
                        file_name,
                        source_line_number,
                    );
                }
                return;
            }

            match self.conditional_stack.last() {
                Some(top) if target.is_empty() || top.target.as_deref() == Some(target) => {
                    self.conditional_stack.pop();
                }
                Some(_) => {
                    if !already_skipping {
                        self.emit_no_output_warning(
                            WarningKind::MismatchedConditionalDirective {
                                directive: directive_text(keyword, target, content),
                            },
                            file_name,
                            source_line_number,
                        );
                    }
                }
                None => {
                    // The stack is empty, so nothing is skipping: always warn.
                    self.emit_no_output_warning(
                        WarningKind::UnmatchedConditionalDirective {
                            directive: directive_text(keyword, target, content),
                        },
                        file_name,
                        source_line_number,
                    );
                }
            }
            return;
        }

        if keyword == "ifeval" {
            // `ifeval` has no single-line or long-form variant, its target must
            // be empty, and its bracketed expression is required and must be a
            // valid comparison. A malformed `ifeval` is dropped (it opens no
            // conditional and does not enclose the lines that follow), with an
            // error logged unless an enclosing conditional is already skipping.
            let malformed_reason = if !target.is_empty() {
                Some("target not permitted")
            } else if content.trim().is_empty() {
                Some("missing expression")
            } else if !IFEVAL_EXPRESSION.is_match(content.trim()) {
                Some("invalid expression")
            } else {
                None
            };

            if let Some(reason) = malformed_reason {
                if !already_skipping {
                    self.emit_no_output_warning(
                        WarningKind::MalformedConditionalDirective {
                            reason: reason.to_owned(),
                            directive: directive_text(keyword, target, content),
                        },
                        file_name,
                        source_line_number,
                    );
                }
                return;
            }

            if !already_skipping {
                self.update_header_values();
            }

            let include = !already_skipping && self.eval_ifeval(content);
            self.conditional_stack.push(Conditional {
                target: None,
                skipping: already_skipping || !include,
                directive_text: directive_text(keyword, target, content),
                origin: self.source_line(file_name, source_line_number),
            });
            return;
        }

        // `ifdef` / `ifndef`.
        if target.is_empty() {
            // Malformed: a target (attribute name) is required. Dropped, with
            // an error logged unless already skipping.
            if !already_skipping {
                self.emit_no_output_warning(
                    WarningKind::MalformedConditionalDirective {
                        reason: "missing target".to_owned(),
                        directive: directive_text(keyword, target, content),
                    },
                    file_name,
                    source_line_number,
                );
            }
            return;
        }

        if !already_skipping {
            self.update_header_values();
        }

        if content.is_empty() {
            // Block form: skip the enclosed lines unless the condition holds
            // (and never include them while already skipping).
            let skipping = already_skipping || !self.eval_ifdef(keyword, target);
            self.conditional_stack.push(Conditional {
                target: Some(target.to_owned()),
                skipping,
                directive_text: directive_text(keyword, target, content),
                origin: self.source_line(file_name, source_line_number),
            });
        } else if !already_skipping && self.eval_ifdef(keyword, target) {
            // Single-line form: the bracketed content is included in place
            // (with no `endif`) when the condition holds.
            self.process_single_line_content(
                content,
                file_name,
                source_line_number,
                has_reported_file,
            );
        }
    }

    /// Drops an include directive line, with nothing emitted in its place, and
    /// records `warning` at the directive's own file and line.
    fn drop_include_line(
        &mut self,
        warning: WarningKind,
        file_name: Option<&str>,
        source_line_number: usize,
        has_reported_file: &mut bool,
    ) {
        self.emit_no_output_warning(warning, file_name, source_line_number);

        // Re-anchor the source map so that the lines that follow map back to
        // their correct original line numbers.
        *has_reported_file = false;
    }

    /// Record a warning for a directive that produces no output.
    ///
    /// A conditional directive, or an include directive whose line is dropped,
    /// produces no output of its own, so there is no output span to resolve
    /// the warning's location against. The directive's originating file and
    /// line are therefore recorded on the warning directly
    /// (via [`DeferredWarning::origin`]); the byte-offset span is a zero-length
    /// best-effort anchor at the current output position.
    ///
    /// [`DeferredWarning::origin`]: crate::parser::DeferredWarning::origin
    fn emit_no_output_warning(
        &mut self,
        warning: WarningKind,
        file_name: Option<&str>,
        source_line_number: usize,
    ) {
        self.warnings.push(DeferredWarning {
            offset: self.output.len(),
            len: 0,
            warning,
            origin: Some(self.source_line(file_name, source_line_number)),
        });
    }

    /// Record a warning for each tag-filter diagnostic raised while resolving
    /// an include directive's `tag(s)` selection.
    ///
    /// Each is located at the include directive's own cursor (its file and
    /// line), matching Asciidoctor's `include_location`. The byte-offset span
    /// is a zero-length best-effort anchor at the current output position.
    fn emit_tag_filter_warnings(
        &mut self,
        diagnostics: &[TagFilterDiagnostic],
        file_name: Option<&str>,
        source_line_number: usize,
    ) {
        for diagnostic in diagnostics {
            let warning = match diagnostic {
                TagFilterDiagnostic::NotFound(names) => {
                    let word = if names.len() > 1 { "tags" } else { "tag" };
                    WarningKind::IncludeTagNotFound {
                        tags: format!("{word} '{}'", names.join(", ")),
                    }
                }
                TagFilterDiagnostic::Unclosed(name) => WarningKind::IncludeTagUnclosed {
                    tag: format!("'{name}'"),
                },
                TagFilterDiagnostic::MismatchedEnd { expected, found } => {
                    WarningKind::IncludeTagMismatchedEnd {
                        expected: format!("'{expected}'"),
                        found: format!("'{found}'"),
                    }
                }
                TagFilterDiagnostic::UnexpectedEnd(name) => WarningKind::IncludeTagUnexpectedEnd {
                    tag: format!("'{name}'"),
                },
            };

            self.warnings.push(DeferredWarning {
                offset: self.output.len(),
                len: 0,
                warning,
                origin: Some(self.source_line(file_name, source_line_number)),
            });
        }
    }

    /// Emit an "unterminated" warning for each conditional directive still open
    /// at the end of preprocessing (i.e. never closed by a matching `endif`).
    ///
    /// Directives are reported in the order they were opened, each located at
    /// its own opening line. Asciidoctor reports an unterminated conditional at
    /// the end of the reader by default, but at the opening directive's line
    /// when `sourcemap` is enabled; this crate always maintains a source map,
    /// so it always reports at the opening line.
    fn emit_unterminated_conditional_warnings(&mut self) {
        // Drain the stack so the directive text can be moved into each warning
        // without cloning; the state is discarded after this call.
        for conditional in std::mem::take(&mut self.conditional_stack) {
            self.warnings.push(DeferredWarning {
                offset: self.output.len(),
                len: 0,
                warning: WarningKind::UnterminatedConditionalDirective {
                    directive: conditional.directive_text,
                },
                origin: Some(conditional.origin),
            });
        }
    }

    /// Emit the bracketed content of a single-line `ifdef`/`ifndef` directive.
    ///
    /// The content is a single line. When it is an attribute entry (e.g.
    /// `ifdef::x[:foo: bar]`) it is applied to the running attribute state so
    /// that later directives and include targets observe it, matching how the
    /// main loop treats attribute entries; otherwise it is emitted verbatim and
    /// left for normal parsing (any `{attr}` references are resolved then).
    fn process_single_line_content(
        &mut self,
        content: &str,
        file_name: Option<&str>,
        source_line_number: usize,
        has_reported_file: &mut bool,
    ) {
        // A single-line conditional whose body is itself an include directive
        // is re-fed through include processing rather than emitted
        // literally, matching Asciidoctor: its reader restores the body
        // as the next line and decrements the look-ahead so a line
        // beginning `include::` is processed
        // again (`replace_next_line`/`@look_ahead -= 1`). The body is right-
        // trimmed first (Asciidoctor's `replace_next_line text.rstrip`) so the
        // anchored include-directive pattern still matches.
        let include_body = content.trim_end();
        if include_body.starts_with("include::")
            && let Some(caps) = INCLUDE_DIRECTIVE.captures(include_body)
        {
            self.process_include_directive(
                &caps,
                include_body,
                file_name,
                source_line_number,
                Fidelity::Transformed(Transform::Rewritten),
                has_reported_file,
            );
            return;
        }

        // Noted before an attribute entry in it is applied, as in the main
        // loop.
        self.note_header_line(content);

        let can_have_attribute = self.can_have_attribute;
        let mut applied_attribute = false;

        if can_have_attribute
            && content.starts_with(':')
            && (content.ends_with(':') || content.contains(": "))
            && let Some(attr) = Attribute::parse(Span::new(content), self.parser)
        {
            let mut warnings: Vec<Warning> = vec![];
            self.parser
                .set_attribute_from_body(&attr.item, &mut warnings);
            applied_attribute = true;
        }

        // The bracketed content is spliced in from within the directive line
        // (`ifdef::name[content]`), so its columns do not align with the
        // origin.
        self.emit_line(
            content,
            file_name,
            source_line_number,
            Fidelity::Transformed(Transform::Rewritten),
            has_reported_file,
        );

        // The main attribute-entry handler leaves `can_have_attribute`
        // unchanged so that consecutive attribute entries are all
        // applied by the preprocessor (and thus observed by later
        // include targets); `emit_line` would instead clear it for this
        // non-empty line. Restore the invariant when the single-line
        // content was itself an attribute entry.
        if applied_attribute {
            self.can_have_attribute = can_have_attribute;
        }
    }

    /// Evaluate an `ifdef`/`ifndef` condition, returning `true` if the enclosed
    /// content should be included.
    ///
    /// Multiple attribute names may be combined with `,` (any is set — logical
    /// OR) or `+` (all are set — logical AND). The spec forbids mixing the two
    /// combinators in a single expression; when they are mixed anyway, the
    /// combinator that appears *first* governs the whole expression and the
    /// target is split on that delimiter alone, so the other delimiter becomes
    /// part of a (never-set) literal attribute name. This mirrors Asciidoctor,
    /// whose `ConditionalDirectiveRx` captures only the first `,`/`+` in the
    /// target. `ifndef` is the logical negation of `ifdef`.
    fn eval_ifdef(&self, keyword: &str, target: &str) -> bool {
        // Attribute names are case-insensitive: the parser stores them
        // lowercased, so the directive's target names are lowercased to match
        // (`ifdef::showScript[]` resolves the `showscript` attribute).
        let is_set = |name: &str| {
            self.parser
                .is_attribute_defined(&attribute_lookup_name(name))
        };

        // Whichever of `,`/`+` appears first in the target selects the
        // combinator; the target is then split on that delimiter alone.
        let comma = target.find(',');
        let plus = target.find('+');

        let comma_first = match (comma, plus) {
            (Some(c), Some(p)) => c < p,
            (Some(_), None) => true,
            _ => false,
        };

        let defined = if comma_first {
            target.split(',').any(is_set)
        } else if plus.is_some() {
            target.split('+').all(is_set)
        } else {
            is_set(target)
        };

        if keyword == "ifndef" {
            !defined
        } else {
            defined
        }
    }

    /// Evaluate an `ifeval` expression, returning `true` if the enclosed
    /// content should be included. A malformed expression (or one whose two
    /// sides cannot be compared) evaluates to false.
    fn eval_ifeval(&self, expr: &str) -> bool {
        let Some(caps) = IFEVAL_EXPRESSION.captures(expr.trim()) else {
            return false;
        };

        let lhs = self.resolve_expr_val(&caps[1]);
        let rhs = self.resolve_expr_val(&caps[3]);
        compare_values(&lhs, &caps[2], &rhs)
    }

    /// Resolve one side of an `ifeval` expression to a typed [`Value`].
    ///
    /// Attribute references are substituted first; a reference to an unset
    /// attribute resolves to the empty string, as in Asciidoctor. A value
    /// enclosed in single or double quotes is always a string; otherwise it is
    /// coerced per the documented rules (empty → nil, `true`/`false` →
    /// boolean, a value with a period → float, anything else → integer).
    fn resolve_expr_val(&self, raw: &str) -> Value {
        let raw = raw.trim();

        // A value wrapped in matching single or double quotes is always a
        // string.
        let quoted_inner = raw
            .strip_prefix('"')
            .and_then(|s| s.strip_suffix('"'))
            .or_else(|| raw.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')));

        match quoted_inner {
            Some(inner) => Value::Str(self.substitute_attributes(inner, MissingAttribute::Drop)),
            None => coerce_unquoted(&self.substitute_attributes(raw, MissingAttribute::Drop)),
        }
    }
}

/// How attribute substitution treats a reference to an unset attribute.
#[derive(Clone, Copy, Debug)]
enum MissingAttribute {
    /// Leave the `{name}` reference in place unchanged, deferring to normal
    /// content parsing (and its `attribute-missing` handling) downstream.
    KeepLiteral,

    /// Resolve the reference to the empty string. This mirrors Asciidoctor's
    /// `attribute_missing: 'drop'` option, which its `ifeval` operand
    /// resolution always applies regardless of the `attribute-missing`
    /// document attribute (see issue #779).
    Drop,

    /// Discard the text the reference occurs in entirely. The substituted text
    /// is still produced (minus the reference), but the caller is expected to
    /// throw it away once
    /// [`substitute_attributes_tracking`](PreprocessorState::substitute_attributes_tracking)
    /// reports a missing reference. This mirrors Asciidoctor's
    /// `attribute_missing: 'drop-line'` option.
    DropLine,
}

/// A value that one side of an `ifeval` expression has been coerced to.
#[derive(Debug, PartialEq)]
enum Value {
    Int(i64),
    Float(f64),
    Str(String),
    Bool(bool),
    Nil,
}

/// Coerce an unquoted `ifeval` operand to a typed [`Value`] per the documented
/// rules.
fn coerce_unquoted(s: &str) -> Value {
    if s.is_empty() {
        return Value::Nil;
    }

    match s {
        "true" => return Value::Bool(true),
        "false" => return Value::Bool(false),
        _ => {}
    }

    if s.chars().all(char::is_whitespace) {
        return Value::Str(" ".to_owned());
    }

    if s.contains('.') {
        Value::Float(ruby_to_f(s))
    } else {
        Value::Int(ruby_to_i(s))
    }
}

/// Reads one of the include budget attributes (`max-include-count` or
/// `max-include-size`), coercing its value as Ruby's `to_i` would. A
/// non-positive value permits no includes at all; an unset attribute means no
/// limit.
fn include_budget_limit(parser: &Parser, name: &str) -> Option<usize> {
    match &*parser.attribute_value(name) {
        InterpretedValue::Value(value) => {
            Some(usize::try_from(ruby_to_i(value).max(0)).unwrap_or(usize::MAX))
        }
        InterpretedValue::Set => Some(0),
        InterpretedValue::Unset => None,
    }
}

/// Removes each underscore that stands between two digits, which Ruby's
/// `String#to_i` and `String#to_f` skip (`1_0` is 10). Any other underscore
/// (doubled, leading or trailing) is kept, so it ends the number, as it does in
/// Ruby (`1__0` is 1).
fn strip_digit_separators(s: &str) -> Cow<'_, str> {
    if !s.contains('_') {
        return Cow::Borrowed(s);
    }

    let mut result = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    let mut after_digit = false;

    while let Some(ch) = chars.next() {
        let separates_digits =
            ch == '_' && after_digit && chars.peek().is_some_and(char::is_ascii_digit);

        if !separates_digits {
            result.push(ch);
        }

        after_digit = ch.is_ascii_digit();
    }

    Cow::Owned(result)
}

/// Parse the leading integer of a string, Ruby `String#to_i` style (a string
/// with no leading numeric portion yields `0`, and a single underscore between
/// two digits is skipped).
///
/// Ruby's integers are unbounded; a value beyond the range of `i64` saturates
/// to `i64::MIN`/`i64::MAX` (by sign) so that a very large magnitude is not
/// mistaken for 0.
pub(crate) fn ruby_to_i(s: &str) -> i64 {
    let mut digits = String::new();

    for (idx, ch) in strip_digit_separators(s.trim()).char_indices() {
        if (idx == 0 && (ch == '+' || ch == '-')) || ch.is_ascii_digit() {
            digits.push(ch);
        } else {
            break;
        }
    }

    digits.parse().unwrap_or_else(|_| {
        if !digits.bytes().any(|b| b.is_ascii_digit()) {
            // No numeric portion at all (empty, or a bare `+`/`-`): 0, as
            // Ruby's `to_i` yields.
            0
        } else if digits.starts_with('-') {
            i64::MIN
        } else {
            i64::MAX
        }
    })
}

/// Parse the leading float of a string, Ruby `String#to_f` style (a string with
/// no leading numeric portion yields `0.0`, and a single underscore between two
/// digits is skipped).
fn ruby_to_f(s: &str) -> f64 {
    let s = strip_digit_separators(s.trim());
    if let Ok(f) = s.parse::<f64>() {
        return f;
    }

    let mut digits = String::new();
    let mut seen_dot = false;

    for (idx, ch) in s.char_indices() {
        if (idx == 0 && (ch == '+' || ch == '-')) || ch.is_ascii_digit() {
            digits.push(ch);
        } else if ch == '.' && !seen_dot {
            seen_dot = true;
            digits.push(ch);
        } else {
            break;
        }
    }

    digits.parse().unwrap_or(0.0)
}

/// Compare two `ifeval` values with the given operator, following Ruby's
/// comparison semantics. Equality across value types is simply `false`; an
/// ordering comparison (`<`, `<=`, `>`, `>=`) between values that cannot be
/// ordered (e.g. a number and a string) fails and yields `false`.
fn compare_values(lhs: &Value, op: &str, rhs: &Value) -> bool {
    // `op` is always one of the six operators matched by `IFEVAL_EXPRESSION`.
    match op {
        "==" => values_equal(lhs, rhs),
        "!=" => !values_equal(lhs, rhs),
        _ => match ordering_of(lhs, rhs) {
            Some(ordering) => match op {
                "<" => ordering.is_lt(),
                "<=" => ordering.is_le(),
                ">" => ordering.is_gt(),

                // The remaining ordering operator is `>=`.
                _ => ordering.is_ge(),
            },
            None => false,
        },
    }
}

fn values_equal(lhs: &Value, rhs: &Value) -> bool {
    match (lhs, rhs) {
        (Value::Int(a), Value::Int(b)) => a == b,
        (Value::Float(a), Value::Float(b)) => a == b,
        (Value::Int(a), Value::Float(b)) | (Value::Float(b), Value::Int(a)) => (*a as f64) == *b,
        (Value::Str(a), Value::Str(b)) => a == b,
        (Value::Bool(a), Value::Bool(b)) => a == b,
        (Value::Nil, Value::Nil) => true,
        _ => false,
    }
}

fn ordering_of(lhs: &Value, rhs: &Value) -> Option<std::cmp::Ordering> {
    match (lhs, rhs) {
        (Value::Int(a), Value::Int(b)) => Some(a.cmp(b)),
        (Value::Float(a), Value::Float(b)) => a.partial_cmp(b),
        (Value::Int(a), Value::Float(b)) => (*a as f64).partial_cmp(b),
        (Value::Float(a), Value::Int(b)) => a.partial_cmp(&(*b as f64)),
        (Value::Str(a), Value::Str(b)) => Some(a.cmp(b)),
        _ => None,
    }
}

/// Returns `true` if `line` could be a conditional preprocessor directive,
/// gating the (more expensive) regex match. An optional leading backslash marks
/// an escaped directive.
fn has_conditional_prefix(line: &str) -> bool {
    let line = line.strip_prefix('\\').unwrap_or(line);
    line.starts_with("ifdef::")
        || line.starts_with("ifndef::")
        || line.starts_with("ifeval::")
        || line.starts_with("endif::")
}

fn to_owned(maybe_file_name: Option<&str>) -> Option<String> {
    maybe_file_name.map(|n| n.to_string())
}

/// Returns `true` if `line` is a `////` comment-block delimiter: a run of four
/// or more slashes and nothing else. A shorter run (`//`, `///`) is a line
/// comment, not a delimiter. This mirrors the comment case of
/// [`RawDelimitedBlock::is_valid_delimiter`](crate::blocks::RawDelimitedBlock).
fn is_comment_block_delimiter(line: &str) -> bool {
    line.len() >= 4 && line.bytes().all(|b| b == b'/')
}

/// Returns `true` if `line` is block metadata that may appear between a
/// `[comment]` attribute line and the block it styles: an attribute-list or
/// anchor line (`[…]`), or a block title (`.text`). Used only to carry
/// comment-block state across the metadata preceding a comment paragraph or
/// open block, so that the paragraph's true first line is the one processed.
fn is_block_metadata_line(line: &str) -> bool {
    if line.starts_with('[') {
        return true;
    }

    // A block title is a leading `.` followed by a non-space, non-`.`
    // character, so it is neither a `....` delimiter nor a `. ` list marker.
    matches!(
        line.strip_prefix('.'),
        Some(rest) if rest.starts_with(|c: char| !c.is_whitespace() && c != '.')
    )
}

/// Parse the attribute list of an `include::` directive from the directive's
/// [`INCLUDE_DIRECTIVE`] captures. Group 2 is the text between the brackets; a
/// directive with no bracketed text yields an empty attribute list.
fn parse_attrlist<'src>(caps: &Captures<'src>, parser: &Parser) -> Attrlist<'src> {
    caps.get(2)
        .map(|attrlist| {
            let span = Span::new(attrlist.as_str());

            Attrlist::parse(span, parser, AttrlistContext::Inline)
                .item
                .item
        })
        .unwrap_or_default()
}

/// Reconstruct a conditional preprocessor directive as written, for use in a
/// diagnostic message (e.g. `endif::on-quest[]`, `ifeval::[1 | 2]`).
fn directive_text(keyword: &str, target: &str, content: &str) -> String {
    format!("{keyword}::{target}[{content}]")
}

/// The characters Ruby's `String#rstrip` removes from the end of a line.
const TRAILING_WHITESPACE: &[char] = &[' ', '\t', '\n', '\r', '\u{0B}', '\u{0C}', '\0'];

/// Remove the trailing whitespace from every line of `source`, as Asciidoctor
/// does to the primary document and to each AsciiDoc include file before it
/// parses them (`Helpers.prepare_source_string`, which calls `rstrip` on every
/// line). Trailing whitespace therefore never changes how a line is
/// recognized, nor does it reach the content of a verbatim block.
///
/// Each line keeps its line ending (`\n` or `\r\n`) so that only the
/// whitespace in front of it is removed; a line holding nothing but whitespace
/// becomes empty. Line and column numbers are unaffected, as only characters at
/// the end of a line are removed.
///
/// Returns the input unchanged (borrowed) when no line has trailing
/// whitespace, which is the common case.
pub(crate) fn trim_trailing_whitespace_per_line(source: &str) -> Cow<'_, str> {
    fn split_line_ending(line: &str) -> (&str, &str) {
        if let Some(content) = line.strip_suffix("\r\n") {
            (content, "\r\n")
        } else if let Some(content) = line.strip_suffix('\n') {
            (content, "\n")
        } else {
            (line, "")
        }
    }

    let needs_trim = source
        .split_inclusive('\n')
        .any(|line| split_line_ending(line).0.ends_with(TRAILING_WHITESPACE));

    if !needs_trim {
        return Cow::Borrowed(source);
    }

    let mut trimmed = String::with_capacity(source.len());
    for line in source.split_inclusive('\n') {
        let (content, line_ending) = split_line_ending(line);
        trimmed.push_str(content.trim_end_matches(TRAILING_WHITESPACE));
        trimmed.push_str(line_ending);
    }

    Cow::Owned(trimmed)
}

/// Returns `true` if `target` names an AsciiDoc file, based on its extension.
///
/// Per the [include directive] spec, a file is treated as AsciiDoc if it has
/// one of these extensions: `.asciidoc`, `.adoc`, `.ad`, `.asc`, or `.txt`. The
/// comparison is case-sensitive, and a target with no extension is not
/// considered AsciiDoc — both matching Asciidoctor.
///
/// [include directive]: https://docs.asciidoctor.org/asciidoc/latest/directives/include/#include-nonasciidoc
fn is_asciidoc_file(target: &str) -> bool {
    const ASCIIDOC_EXTENSIONS: [&str; 5] = ["asciidoc", "adoc", "ad", "asc", "txt"];

    let file_name = target.rsplit('/').next().unwrap_or(target);

    match file_name.rsplit_once('.') {
        // A leading dot (e.g. `.adoc`) denotes a hidden file with no extension.
        Some((stem, ext)) if !stem.is_empty() => ASCIIDOC_EXTENSIONS.contains(&ext),
        _ => false,
    }
}

/// Computes the file name to record for the content of a nested `include::`
/// directive's target — the `source` a further-nested `include::` inside it
/// resolves relative to (see [`IncludeFileHandler::resolve_target`]) and the
/// file name attached to its content in diagnostics and the [`SourceMap`].
///
/// `target` is the directive's target exactly as written, which is relative
/// to the directory of the file that contains the directive (`container`;
/// `None` for the primary document). A target several levels deep must
/// therefore be combined with `container`'s own directory to still name the
/// right file — otherwise a directive nested inside a file that itself lives
/// in a subdirectory resolves as if that subdirectory did not exist. This
/// mirrors the path arithmetic Asciidoctor's `PreprocessorReader` performs
/// when it pushes a nested include onto its stack (deriving the new cursor's
/// `dir` from the containing cursor's `dir` and the target), but — like
/// [`IncludeFileHandler::resolve_target`] itself — stays purely lexical: no
/// filesystem access, and no safe-mode jailing (that is the handler's
/// responsibility; see `resolve_target`'s contract).
///
/// An absolute target (a leading `/` or `\`, a Windows drive prefix such as
/// `C:`, or a URI such as `https://…`) is kept as-is: however the handler
/// interprets it, it does not need `container`'s directory to make sense of
/// it.
///
/// A `container` that is itself a URI (a host-supplied
/// [`IncludeFileHandler`](crate::parser::IncludeFileHandler) may fetch remote
/// content, even though this crate's own handlers never
/// resolve one — see the `remote-fetch-not-planned` note on
/// [`IncludeFileHandler::resolve_target`]) is joined with [`join_uri_path`],
/// which folds `target`'s segments into the URI's path *without* disturbing
/// its scheme and authority (`scheme://host:port`) — the naive
/// separator-based join [`join_local_path`] performs would collapse the `//`
/// after the scheme, since it looks like a doubled path separator.
///
/// [`IncludeFileHandler::resolve_target`]: crate::parser::IncludeFileHandler::resolve_target
fn nested_file_name(container: Option<&str>, target: &str) -> String {
    if is_uri(target) || is_absolute_path(target) {
        return target.to_owned();
    }

    match container {
        Some(container) if is_uri(container) => join_uri_path(container, target),
        _ => join_local_path(container, target),
    }
}

/// Joins `target` onto the directory of `container` (or, with no `container`,
/// returns `target`'s own cleaned-up path) using plain `/`-separated
/// (filesystem-style) path arithmetic. See [`nested_file_name`], which
/// dispatches here for a `container` that is not a URI.
///
/// `container`'s directory may itself be absolute (a Posix `/`, a Windows `\`
/// or drive prefix, or a UNC/verbatim `\\` — see [`path_root`]); that root is
/// carried through to the result rather than folded as a segment, so an
/// absolute container's own absoluteness is not lost. Feeding it through
/// [`push_path_segment`] undistinguished from an ordinary segment — as an
/// earlier version of this function did — collapses a leading `/` (or `\\`)
/// into an empty component and silently drops it, the same way a doubled
/// separator would, turning `/tmp/docs/doc.adoc` into a relative-looking
/// `tmp/docs/…`.
fn join_local_path(container: Option<&str>, target: &str) -> String {
    // The root must be split off *before* taking the directory: a container
    // that names a file directly at its root (e.g. `/doc.adoc`) has nothing
    // before its last separator, so finding the directory first and only then
    // looking for a root would see an empty string and miss the root that was
    // right there in the separator itself.
    let (root, dir) = match container.map(path_root) {
        Some((root, rest)) => (root, directory_of(rest)),
        None => (String::new(), ""),
    };

    let mut segments: Vec<&str> = Vec::new();
    for segment in dir.split(['/', '\\']) {
        push_path_segment(&mut segments, segment);
    }
    for segment in target.split(['/', '\\']) {
        push_path_segment(&mut segments, segment);
    }

    format!("{root}{}", segments.join("/"))
}

/// Splits `path` into its root — a Posix `/`, a UNC/verbatim authority
/// (`//server/share`), or a Windows drive prefix such as `C:/` or `C:\` —
/// and the remainder that follows it, normalizing the root to forward
/// slashes (with a single trailing one) so it concatenates directly onto the
/// `/`-joined result [`join_local_path`] builds around it. A `path` with none
/// of these (a relative path) has an empty root and is returned unchanged as
/// the remainder.
///
/// Mirrors what [`is_absolute_path`] treats as absolute, but — unlike that
/// predicate, which only asks yes/no — also hands back the root text
/// separately from the rest of the path, so a caller can fold the remainder's
/// segments (resolving `.`/`..`) without that folding mistaking the root's
/// own separator(s) for empty segments to drop, or — for a UNC path — its
/// server and share components for ordinary foldable segments a `..` could
/// pop past. A UNC path's authority is exactly two components (`server` and
/// `share`); Windows requires both, so both are folded into the root here —
/// leaving either foldable, as an earlier version of this function did,
/// would let enough `..` segments in the target climb past the share, or even
/// the server, producing a malformed result such as `//server/other.adoc` or
/// `//../other.adoc`. The same reasoning is why [`join_uri_path`] carves a
/// URI's `scheme://host` out as an untouched origin rather than folding it.
fn path_root(path: &str) -> (String, &str) {
    if path.starts_with("//") || path.starts_with(r"\\") {
        let rest = &path[2..];

        // Consume the server and share components (each up to its own
        // trailing separator, or the rest of the string if there is no
        // further separator) into the root before folding begins.
        let mut end = 0;
        for _ in 0..2 {
            end += match rest[end..].find(['/', '\\']) {
                Some(index) => index + 1,
                None => rest.len() - end,
            };
        }
        let authority = rest[..end].trim_end_matches(['/', '\\']).replace('\\', "/");

        return (format!("//{authority}/"), &rest[end..]);
    }

    if let Some(rest) = path.strip_prefix(['/', '\\']) {
        return ("/".to_owned(), rest);
    }

    let mut chars = path.chars();
    if let (Some(letter), Some(':')) = (chars.next(), chars.next())
        && letter.is_ascii_alphabetic()
    {
        let rest = path[2..].strip_prefix(['/', '\\']).unwrap_or(&path[2..]);
        return (format!("{}:/", letter.to_ascii_uppercase()), rest);
    }

    (String::new(), path)
}

/// Joins `target` onto the directory of `container`, a URI (`container` must
/// satisfy [`is_uri`]), keeping its scheme and authority
/// (`scheme://host:port`) intact and folding path segments only in the
/// portion that follows. See [`nested_file_name`], which dispatches here for
/// a URI `container`.
fn join_uri_path(container: &str, target: &str) -> String {
    // `container` matched `is_uri`, so it has a `scheme://` prefix; the
    // authority runs from there to the next `/` (or the end of the string, if
    // the URI has no path component).
    let scheme_end = container.find("://").map_or(0, |index| index + 3);
    let authority_end = container[scheme_end..]
        .find('/')
        .map_or(container.len(), |index| scheme_end + index);
    let origin = &container[..authority_end];
    let path = &container[authority_end..];

    let mut segments: Vec<&str> = Vec::new();
    for segment in directory_of(path).split('/') {
        push_path_segment(&mut segments, segment);
    }
    for segment in target.split(['/', '\\']) {
        push_path_segment(&mut segments, segment);
    }

    format!("{origin}/{}", segments.join("/"))
}

/// Folds a single path `segment` onto `segments`: `.` and empty components
/// (e.g. from a doubled separator) are dropped, and `..` pops the previous
/// segment — unless there is nothing to pop (an empty stack, or a `..` on
/// top), in which case it is kept, so a target may still climb above the
/// directory it started from.
fn push_path_segment<'a>(segments: &mut Vec<&'a str>, segment: &'a str) {
    match segment {
        "" | "." => {}
        ".." => match segments.last() {
            Some(&last) if last != ".." => {
                segments.pop();
            }
            _ => segments.push(".."),
        },
        other => segments.push(other),
    }
}

/// Returns the directory portion of `path`: everything before the final path
/// separator, or the empty string when `path` has none. Both `/` and `\` are
/// honored, since a directive's target may have been written on either
/// platform.
fn directory_of(path: &str) -> &str {
    match path.rfind(['/', '\\']) {
        Some(index) => &path[..index],
        None => "",
    }
}

/// Whether `path` is absolute: it begins with `/` or `\`, or with a Windows
/// drive prefix such as `C:`.
fn is_absolute_path(path: &str) -> bool {
    path.starts_with('/') || path.starts_with('\\') || {
        let mut chars = path.chars();
        matches!(
            (chars.next(), chars.next()),
            (Some(letter), Some(':')) if letter.is_ascii_alphabetic()
        )
    }
}

/// The [`Catalog`](crate::document::Catalog) include-registry key for an
/// AsciiDoc include `target`: the target with its AsciiDoc file extension
/// removed, matching the path an inter-document xref target interprets to (see
/// [`interpret_xref_target`](crate::content)). `target` must name an AsciiDoc
/// file (see [`is_asciidoc_file`]).
///
/// The key is the target as written in the `include::` directive. Only
/// directives written in the outermost document are registered (see the
/// `includes` field of [`PreprocessorState`]), so the key is always relative to
/// that document — the coordinate system an inter-document xref target uses.
fn include_catalog_key(target: &str) -> &str {
    // `target` names an AsciiDoc file, so its final `.`-delimited segment is
    // the extension to strip; only the trailing extension is removed, so a
    // path that contains a period elsewhere
    // (`using-.net-web-services.adoc`) keeps it.
    match target.rsplit_once('.') {
        Some((stem, _ext)) if !stem.is_empty() => stem,
        _ => target,
    }
}

/// Reports whether an `include::` directive with the given attributes merges
/// the file *in full*, as opposed to selecting only a portion of it.
///
/// A `lines` selection is always partial. A `tag(s)` selection is partial too,
/// except for the `**` wildcard, which selects every line of the file (both
/// tagged and untagged regions) and so is a full include — matching
/// Asciidoctor's `catalog[:includes]` bookkeeping.
fn is_full_include(attrlist: &Attrlist<'_>) -> bool {
    if attrlist
        .named_attribute("lines")
        .map(|a| a.value())
        .is_some_and(|v| !v.is_empty())
    {
        return false;
    }

    match attrlist
        .named_attribute("tags")
        .or_else(|| attrlist.named_attribute("tag"))
        .map(|a| a.value())
        .filter(|v| !v.is_empty())
    {
        // `tags=**` selects the whole file; any other selection is partial.
        Some(tags) => tags.trim() == "**",
        None => true,
    }
}

/// Returns `true` if `target` is a URI (i.e. it begins with a scheme followed
/// by `://`, such as `https://`, `http://`, or `ftp://`).
fn is_uri(target: &str) -> bool {
    URI_PREFIX.is_match(target)
}

/// Returns `true` if `value` names the UTF-8 encoding. The comparison is
/// case-insensitive and ignores a hyphen, so `utf-8`, `UTF-8`, `utf8`, and
/// `UTF8` are all recognized.
fn is_utf8_encoding(value: &str) -> bool {
    let normalized: String = value
        .trim()
        .to_ascii_lowercase()
        .chars()
        .filter(|&c| c != '-')
        .collect();
    normalized == "utf8"
}

/// Split a delimited attribute value (`lines`/`tags`) into its entries. Per the
/// spec, a comma is used as the separator if one is present; otherwise a
/// semicolon is used (which is why a comma-separated list must be quoted while
/// a semicolon-separated list need not be). Empty entries are dropped.
fn split_delimited_value(value: &str) -> impl Iterator<Item = &str> {
    let delimiter = if value.contains(',') { ',' } else { ';' };
    value
        .split(delimiter)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

/// Apply the `lines` or `tag(s)` selection of an include directive to the raw
/// included text, returning the selected lines (each terminated by a line
/// feed).
///
/// If neither attribute is present the text is returned unchanged. The `lines`
/// attribute takes precedence over `tag(s)` when both are given, matching
/// Asciidoctor.
///
/// The second element of the returned tuple carries any
/// [`TagFilterDiagnostic`]s raised while resolving a `tag(s)` selection (a
/// requested tag that was not found, or a malformed tag directive within the
/// include file); the caller turns each into a warning located at the include
/// directive.
///
/// See `include-lines.adoc` and `include-tagged-regions.adoc`.
fn select_included_lines(
    text: &str,
    attrlist: &Attrlist<'_>,
) -> (String, Vec<TagFilterDiagnostic>) {
    if let Some(lines) = attrlist
        .named_attribute("lines")
        .map(|a| a.value())
        .filter(|v| !v.is_empty())
    {
        return (select_by_line_ranges(text, lines), vec![]);
    }

    // `tag` (singular) and `tags` (plural) are equivalent; the singular form is
    // conventionally used for a single tag but accepts the same syntax.
    if let Some(tags) = attrlist
        .named_attribute("tags")
        .or_else(|| attrlist.named_attribute("tag"))
        .map(|a| a.value())
        .filter(|v| !v.is_empty())
    {
        return select_by_tags(text, tags);
    }

    (text.to_string(), vec![])
}

/// A problem detected while applying a `tag(s)` include selection, to be
/// reported (by the caller) as a warning located at the include directive.
#[derive(Debug)]
enum TagFilterDiagnostic {
    /// One or more requested (non-negated) tags were never found in the include
    /// file. Carries the missing tag names in the order they were requested.
    NotFound(Vec<String>),

    /// A tagged region was opened but never closed before the end of the file.
    Unclosed(String),

    /// An `end::` directive named a tag other than the one currently open. The
    /// fields are the expected (open) tag and the tag actually found.
    MismatchedEnd { expected: String, found: String },

    /// An `end::` directive was found with no corresponding open region.
    UnexpectedEnd(String),
}

/// Select the lines of `text` that fall within any of the ranges named in the
/// `lines` attribute value (`spec`). A single line number is a range of one
/// line; `from..to` is inclusive; an empty or negative end (`from..` or
/// `from..-1`) extends to the end of the file.
fn select_by_line_ranges(text: &str, spec: &str) -> String {
    // Each range is `(from, Some(to))` or `(from, None)` for an open-ended
    // range.
    let ranges: Vec<(usize, Option<usize>)> = split_delimited_value(spec)
        .map(|entry| {
            if let Some((from, to)) = entry.split_once("..") {
                // A non-numeric start coerces to 0, matching Ruby
                // `String#to_i`. Since line numbers are 1-based
                // this behaves the same as a start
                // of 1 (the range still begins at the first line).
                let from = from.trim().parse().unwrap_or(0);
                let to = to.trim();
                let to = match to.parse::<i64>() {
                    Ok(to) if to >= 0 => Some(to as usize),

                    // Empty, `-1`, or any negative value extends to the last
                    // line.
                    _ => None,
                };
                (from, to)
            } else {
                let n = entry.parse().unwrap_or(0);
                (n, Some(n))
            }
        })
        // A reversed range (`from` past a concrete `to`, e.g. `10..5`) selects no
        // lines, so it is dropped. If every range is invalid this way, the
        // `lines` attribute is ignored entirely (see below), matching
        // Asciidoctor.
        .filter(|&(from, to)| to.is_none_or(|to| from <= to))
        .collect();

    // With no valid range remaining, the `lines` attribute is ignored and the
    // whole file is included (rather than nothing).
    if ranges.is_empty() {
        return text.to_string();
    }

    let mut output = String::new();
    for (index, line) in text.lines().enumerate() {
        let line_number = index + 1;
        if ranges
            .iter()
            .any(|&(from, to)| line_number >= from && to.is_none_or(|to| line_number <= to))
        {
            output.push_str(line);
            output.push('\n');
        }
    }
    output
}

/// Select the lines of `text` enclosed by the tagged regions named in the
/// `tag(s)` attribute value (`spec`), following the tag-filtering rules in
/// `include-tagged-regions.adoc`. Lines that contain a tag directive are always
/// discarded.
fn select_by_tags(text: &str, spec: &str) -> (String, Vec<TagFilterDiagnostic>) {
    let mut diagnostics: Vec<TagFilterDiagnostic> = vec![];

    // Build the ordered set of tag directives, mapping each name to whether it
    // is included (`true`) or excluded (`!name` -> `false`). A repeated name
    // keeps its first position but takes the last directive's value; the
    // index map keeps that deduplication linear in the number of entries.
    let mut inc_tags: Vec<(&str, bool)> = vec![];
    let mut inc_index: HashMap<&str, usize> = HashMap::new();
    for entry in split_delimited_value(spec) {
        let (name, include) = match entry.strip_prefix('!') {
            Some(name) => (name, false),
            None => (entry, true),
        };

        // Skip an empty entry or a lone `!` (which has no tag name).
        if name.is_empty() {
            continue;
        }
        match inc_index.get(name).and_then(|&i| inc_tags.get_mut(i)) {
            Some(existing) => existing.1 = include,
            None => {
                inc_index.insert(name, inc_tags.len());
                inc_tags.push((name, include));
            }
        }
    }

    // The set of requested, non-negated tag names (excluding the `*`/`**`
    // wildcards), in request order — used to report any that are never found.
    let requested_named: Vec<&str> = inc_tags
        .iter()
        .filter(|(name, include)| *include && *name != "*" && *name != "**")
        .map(|(name, _)| *name)
        .collect();

    // The named tags that a `tag::` directive in the file opens, so a requested
    // tag that does appear is not reported as missing.
    let mut seen_tags: HashSet<&str> = HashSet::new();

    // Resolve the base selection (whether lines outside any tag are kept) and
    // the wildcard (the default selection for an unnamed tagged region), then
    // remove the wildcard entries from the named set. This mirrors Asciidoctor.
    //
    // `take` is linear, but it runs at most twice, so this stays linear
    // overall.
    let take = |tags: &mut Vec<(&str, bool)>, name: &str| -> Option<bool> {
        tags.iter()
            .position(|(n, _)| *n == name)
            .map(|i| tags.remove(i).1)
    };

    let mut wildcard: Option<bool> = None;
    let base_select: bool;

    if let Some(double) = take(&mut inc_tags, "**") {
        base_select = double;
        if let Some(single) = take(&mut inc_tags, "*") {
            wildcard = Some(single);
        } else if !double && inc_tags.first().map(|(_, v)| *v) == Some(false) {
            wildcard = Some(true);
        }
    } else if inc_index.contains_key("*") {
        if inc_tags.first().map(|(n, _)| *n) == Some("*") {
            let single = take(&mut inc_tags, "*").unwrap_or(false);
            wildcard = Some(single);
            base_select = !single;
        } else {
            wildcard = take(&mut inc_tags, "*");
            base_select = false;
        }
    } else {
        // With only named inclusions/exclusions, non-tagged lines are kept only
        // when every named tag is an exclusion.
        base_select = !inc_tags.iter().any(|(_, v)| *v);
    }

    // The remaining named directives, keyed by name, so each `tag::` directive
    // in the file is resolved in constant time.
    let named_tags: HashMap<&str, bool> = inc_tags.into_iter().collect();

    let mut output = String::new();
    let mut select = base_select;
    let mut active_tag: Option<String> = None;

    // Each entry records the tag name and the `select` state to restore when
    // the region is closed.
    let mut tag_stack: Vec<(String, bool)> = vec![];

    for line in text.lines() {
        if let Some((is_end, name)) = find_tag_directive(line) {
            if is_end {
                if active_tag.as_deref() == Some(name) {
                    tag_stack.pop();
                    match tag_stack.last() {
                        Some((tag, sel)) => {
                            active_tag = Some(tag.clone());
                            select = *sel;
                        }
                        None => {
                            active_tag = None;
                            select = base_select;
                        }
                    }
                } else if named_tags.contains_key(name) {
                    if let Some(idx) = tag_stack.iter().rposition(|(n, _)| n == name) {
                        // The named region is open, but it is not the innermost
                        // one: an inner region was left unclosed. Report the
                        // mismatch and close the named region (the still-open
                        // inner regions are reported as unclosed at end of
                        // file). This matches Asciidoctor, which removes the
                        // matched entry from the stack while leaving the active
                        // (innermost) region in effect.
                        diagnostics.push(TagFilterDiagnostic::MismatchedEnd {
                            expected: active_tag.clone().unwrap_or_default(),
                            found: name.to_string(),
                        });
                        tag_stack.remove(idx);
                    } else {
                        // No open region for this tag at all.
                        diagnostics.push(TagFilterDiagnostic::UnexpectedEnd(name.to_string()));
                    }
                }
            } else {
                // Only a region that the include names, or any region under a
                // wildcard, is tracked. Like Asciidoctor, ignore a directive
                // for any other tag (which may be no more than prose that
                // mentions one), other than to drop its line.
                select = if let Some(&named) = named_tags.get(name) {
                    seen_tags.insert(name);
                    named
                } else if let Some(wildcard) = wildcard {
                    // An unnamed region uses the wildcard default, unless we
                    // are already inside an unselected region (then it stays
                    // excluded).
                    if active_tag.is_some() && !select {
                        false
                    } else {
                        wildcard
                    }
                } else {
                    continue;
                };
                tag_stack.push((name.to_string(), select));
                active_tag = Some(name.to_string());
            }

            // Directive lines are never emitted.
        } else if select {
            output.push_str(line);
            output.push('\n');
        }
    }

    // Any region still open at end of file was never closed.
    for (name, _) in &tag_stack {
        diagnostics.push(TagFilterDiagnostic::Unclosed(name.clone()));
    }

    // Any requested (non-negated) tag that never appeared as a directive is
    // reported together, in the order the tags were requested.
    let missing: Vec<String> = requested_named
        .into_iter()
        .filter(|name| !seen_tags.contains(name))
        .map(str::to_string)
        .collect();
    if !missing.is_empty() {
        diagnostics.push(TagFilterDiagnostic::NotFound(missing));
    }

    (output, diagnostics)
}

/// Locate a tag directive (`tag::NAME[]` or `end::NAME[]`) within `line`.
///
/// Returns `(is_end, name)` when found. The directive must follow a word
/// boundary and be followed by a space, a carriage return, or the end of the
/// line, matching Asciidoctor's `TagDirectiveRx`.
fn find_tag_directive(line: &str) -> Option<(bool, &str)> {
    if !line.contains("::") || !line.contains("[]") {
        return None;
    }

    for caps in TAG_DIRECTIVE.captures_iter(line) {
        // The `regex` crate has no look-ahead, so verify the trailing context
        // (end of line, space, or carriage return) manually.
        let whole = caps.get(0)?;
        let trailing_ok = match line[whole.end()..].chars().next() {
            None => true,
            Some(c) => c == ' ' || c == '\r',
        };
        if trailing_ok {
            let is_end = &caps[1] == "end";
            return Some((is_end, caps.get(2)?.as_str()));
        }
    }

    None
}

/// Per-line record of how [`reindent_included_lines`] changed each line of an
/// included block, so the resulting source-map segments can be tagged with the
/// right [`Fidelity`]. An empty record (the common case, no reindent applied)
/// reports every line as [`Fidelity::Verbatim`].
#[derive(Debug, Default)]
struct Reindented {
    /// `changes[i]` is the transform applied to the 1-based line `i + 1`, or
    /// `None` when that line was left unchanged. Reindenting never adds or
    /// removes lines, so this indexes the same lines the recursive
    /// [`process_adoc_include`](PreprocessorState::process_adoc_include) pass
    /// re-tokenizes.
    changes: Vec<Option<Transform>>,
}

impl Reindented {
    /// The fidelity of the 1-based `line` of the reindented block: the recorded
    /// transform if that line was changed, otherwise [`Fidelity::Verbatim`].
    fn fidelity_for(&self, line: usize) -> Fidelity {
        match self.changes.get(line.wrapping_sub(1)).copied().flatten() {
            Some(transform) => Fidelity::Transformed(transform),
            None => Fidelity::Verbatim,
        }
    }
}

/// Normalize the block indentation of included content per the `indent`
/// attribute and, when the `tabsize` attribute is set, expand tabs to spaces.
///
/// Tab expansion applies whenever `tabsize` is positive, regardless of whether
/// the `indent` attribute is set. Indentation normalization is applied only
/// when `indent` is present and non-negative. If neither adjustment applies the
/// text is returned unchanged. See `include-with-indent.adoc`.
///
/// The returned [`Reindented`] records, per line, whether the content was
/// changed (and by which transform), so the preprocessor can mark the
/// corresponding source-map segments as non-verbatim.
///
/// Both widths are clamped to [`MAX_INDENT_WIDTH`]; the returned warnings name
/// each width that was clamped (only when the clamped width was actually used).
fn reindent_included_lines(
    text: String,
    attrlist: &Attrlist<'_>,
    parser: &Parser,
) -> (String, Reindented, Vec<WarningKind>) {
    // Asciidoctor coerces the value with `String#to_i` (a non-numeric value
    // yields 0). A negative value disables indentation normalization.
    let indent: Option<i64> = attrlist
        .named_attribute("indent")
        .map(|a| parse_width(a.value()));

    let tab_size = match &*parser.attribute_value("tabsize") {
        InterpretedValue::Value(v) => parse_width(v),
        _ => 0,
    };

    let expand = tab_size > 0 && text.contains('\t');
    let apply_indent = matches!(indent, Some(i) if i >= 0);
    if !expand && !apply_indent {
        return (text, Reindented::default(), vec![]);
    }

    let mut clamped = vec![];

    let tab_size = if expand {
        clamp_width("tabsize", tab_size, &mut clamped)
    } else {
        0
    };
    let indent = match indent {
        Some(i) if apply_indent => clamp_width("indent", i, &mut clamped),
        _ => 0,
    };

    let mut lines: Vec<String> = text.lines().map(str::to_string).collect();

    // Keep the pre-transform lines so each output line's fidelity can be
    // determined by comparison — only the lines that actually changed lose
    // their verbatim column mapping.
    let originals = lines.clone();

    if expand {
        for line in lines.iter_mut() {
            *line = expand_tabs(line, tab_size);
        }
    }

    if apply_indent {
        // Tabs, if any, have already been expanded above. This is the same
        // adjustment a verbatim block's own `indent` attribute makes, as both
        // go through Asciidoctor's `Parser.adjust_indentation!`.
        set_block_indent(&mut lines, indent);
    }

    let changes = originals
        .iter()
        .zip(&lines)
        .map(|(original, reindented)| {
            if original == reindented {
                None
            } else if expand && original.contains('\t') {
                // A line whose tabs were expanded: attribute the change to tab
                // expansion, the dominant column shift, even if `indent` also
                // adjusted it.
                Some(Transform::TabExpansion)
            } else {
                Some(Transform::Reindent)
            }
        })
        .collect();

    let mut output = lines.join("\n");
    if !output.is_empty() || !text.is_empty() {
        output.push('\n');
    }

    (output, Reindented { changes }, clamped)
}

/// The largest `indent` or `tabsize` width honored when re-indenting included
/// content or the content of a verbatim block. Each indented line (or each
/// expanded tab) allocates up to this many spaces, so without a cap a single
/// directive or block attribute such as `indent=2^62` would request an
/// allocation large enough to abort the process. No realistic document indents
/// by, or sets tab stops at, anywhere near this many columns. (Asciidoctor has
/// no such cap.)
pub(crate) const MAX_INDENT_WIDTH: usize = 256;

/// Convert a non-negative `indent` or `tabsize` width (named `name`) to the
/// width actually used, clamping it to [`MAX_INDENT_WIDTH`]. A width that had
/// to be clamped pushes an [`IndentWidthClamped`] warning onto `clamped`.
///
/// [`IndentWidthClamped`]: WarningKind::IndentWidthClamped
pub(crate) fn clamp_width(name: &str, width: i64, clamped: &mut Vec<WarningKind>) -> usize {
    // Only non-negative widths reach here, so a failed conversion can only
    // mean a width too large for `usize`.
    match usize::try_from(width) {
        Ok(width) if width <= MAX_INDENT_WIDTH => width,
        _ => {
            clamped.push(WarningKind::IndentWidthClamped {
                attribute: name.to_string(),
                maximum: MAX_INDENT_WIDTH,
            });

            MAX_INDENT_WIDTH
        }
    }
}

/// Parse an `indent` or `tabsize` width the way Ruby's `String#to_i` would for
/// the values that matter here: an integer, with surrounding whitespace
/// ignored. A value too large (or too small) for `i64` saturates rather than
/// falling back to 0, so it is clamped like any other oversized width instead
/// of silently being treated as zero. Any other unparseable value yields 0.
pub(crate) fn parse_width(value: &str) -> i64 {
    match value.trim().parse::<i64>() {
        Ok(width) => width,
        Err(err) => match err.kind() {
            IntErrorKind::PosOverflow => i64::MAX,
            IntErrorKind::NegOverflow => i64::MIN,
            _ => 0,
        },
    }
}

/// Expand tabs in `line` to spaces, advancing to the next multiple of
/// `tab_size` (a proper tab stop, not a fixed number of spaces).
pub(crate) fn expand_tabs(line: &str, tab_size: usize) -> String {
    if !line.contains('\t') {
        return line.to_string();
    }

    let mut output = String::new();
    let mut column = 0;
    for ch in line.chars() {
        if ch == '\t' {
            let spaces = tab_size - (column % tab_size);
            output.extend(std::iter::repeat_n(' ', spaces));
            column += spaces;
        } else {
            output.push(ch);
            column += 1;
        }
    }
    output
}

static TAG_DIRECTIVE: LazyLock<Regex> = LazyLock::new(|| {
    #[allow(clippy::unwrap_used)]
    // Matches `tag::NAME[]` / `end::NAME[]` following a word boundary. The
    // trailing context (end of line, space, or carriage return) is checked
    // separately in `find_tag_directive` because the `regex` crate lacks
    // look-ahead. Group 1 captures the keyword; group 2 the (non-space) name.
    Regex::new(r#"\b(tag|end)::(\S+?)\[\]"#).unwrap()
});

static URI_PREFIX: LazyLock<Regex> = LazyLock::new(|| {
    #[allow(clippy::unwrap_used)]
    // A scheme (letter followed by letters/digits/`.`/`+`/`-`) plus `://`.
    Regex::new(r#"^[A-Za-z][A-Za-z0-9.+-]*://"#).unwrap()
});

static INCLUDE_DIRECTIVE: LazyLock<Regex> = LazyLock::new(|| {
    #[allow(clippy::unwrap_used)]
    Regex::new(
        r#"(?x)                      # Extended (verbose) mode

        ^                           # Start of string

        include::                   # Literal 'include::' macro prefix

        (                           # (1) Target path
            [^\s\[]                   #   First char: not space or '['
            (?: [^\[]* [^\s\[] )?     #   Optional middle part ending with non-space/non-'['
        )                           # end capture group 1

        \[                          # Literal '[' starting the attributes block

        ([^\]].+)?                  # (2) Optional contents inside brackets (lazy by default)

        \]                          # Literal closing bracket

        $                           # End of line
        "#,
    )
    .unwrap()
});

static ATTRIBUTE_REFERENCE: LazyLock<Regex> = LazyLock::new(|| {
    // The attribute-name class `\w` (Unicode `\p{Word}`) matches Asciidoctor's
    // `#{CG_WORD}[#{CC_WORD}-]*`, so a Unicode-named attribute resolves in
    // preprocessor contexts too (e.g. `include::{café}[]` and conditional
    // directives), consistent with the main substitution matcher and with
    // `is_word_char`.
    //
    // Groups 1 and 3 capture the optional escaping backslash before the opening
    // (`\{name}`) and closing (`{name\}`) brace, respectively; either one marks
    // the reference escaped. This mirrors Asciidoctor's `(\\)?\{…(\\)?\}` and
    // the main substitution matcher in `content::substitution_step`.
    #[allow(clippy::unwrap_used)]
    Regex::new(r#"(\\)?\{(\w[\w-]*)(\\)?\}"#).unwrap()
});

static CONDITIONAL_DIRECTIVE: LazyLock<Regex> = LazyLock::new(|| {
    #[allow(clippy::unwrap_used)]
    Regex::new(
        r#"(?x)                          # Extended (verbose) mode

        ^                               # Start of line

        (\\)?                           # (1) Optional escaping backslash

        (ifdef|ifndef|ifeval|endif)     # (2) Directive keyword

        ::                              # Literal '::' separator

        ([^\[\s]*)                      # (3) Target (attribute expression), may be
                                        #     empty; like Asciidoctor's `\S*?`, it
                                        #     cannot contain whitespace

        \[                             # Literal '[' opening the brackets

        (.*)                            # (4) Bracketed content, may be empty

        \]                             # Literal closing ']'

        $                               # End of line
        "#,
    )
    .unwrap()
});

static IFEVAL_EXPRESSION: LazyLock<Regex> = LazyLock::new(|| {
    #[allow(clippy::unwrap_used)]
    Regex::new(r#"(?s)^(.+?)\s*(==|!=|<=|>=|<|>)\s*(.+)$"#).unwrap()
});

#[cfg(test)]
mod tests {
    #![allow(clippy::indexing_slicing)]
    #![allow(clippy::unwrap_used)]

    use std::borrow::Cow;

    use crate::{
        SafeMode,
        parser::{
            IncludeContent, IncludeContext, IncludeFileHandler, IncludeResolution, SourceLine,
            preprocessor::{MAX_INDENT_WIDTH, preprocess, trim_trailing_whitespace_per_line},
        },
        tests::{fixtures::inline_file_handler::InlineFileHandler, prelude::*},
    };

    #[test]
    fn no_preprocessor_directives() {
        let source =
            "= Document Title\n\nThis is a simple document with no includes or conditionals.";
        let parser = Parser::default().with_primary_file_name("test.adoc");

        let (processed_source, source_map, _warnings, _includes) = preprocess(source, &parser);

        assert_eq!(
            processed_source,
            "= Document Title\n\nThis is a simple document with no includes or conditionals.\n"
        );

        assert_eq!(
            source_map.original_file_and_line(1),
            Some(SourceLine::new(Some("test.adoc".to_owned()), 1))
        );
    }

    #[test]
    fn simple_include_directive() {
        let source = "= Document Title\n\ninclude::shared.adoc[]\n\nMore content.";

        let handler = InlineFileHandler::from_pairs([(
            "shared.adoc",
            "This is shared content.\n\nWith multiple lines.\n",
        )]);

        let parser = Parser::default()
            .with_safe_mode(SafeMode::Server)
            .with_primary_file_name("main.adoc")
            .with_include_file_handler(handler);

        let (processed_source, source_map, _warnings, _includes) = preprocess(source, &parser);

        assert_eq!(
            processed_source,
            "= Document Title\n\nThis is shared content.\n\nWith multiple lines.\n\nMore content.\n"
        );

        assert_eq!(
            source_map.original_file_and_line(1),
            Some(SourceLine::new(Some("main.adoc".to_owned()), 1))
        );
        assert_eq!(
            source_map.original_file_and_line(2),
            Some(SourceLine::new(Some("main.adoc".to_owned()), 2))
        );
        assert_eq!(
            source_map.original_file_and_line(3),
            Some(SourceLine::new_included(Some("shared.adoc".to_owned()), 1))
        );
        assert_eq!(
            source_map.original_file_and_line(4),
            Some(SourceLine::new_included(Some("shared.adoc".to_owned()), 2))
        );
        assert_eq!(
            source_map.original_file_and_line(5),
            Some(SourceLine::new_included(Some("shared.adoc".to_owned()), 3))
        );
        assert_eq!(
            source_map.original_file_and_line(6),
            Some(SourceLine::new(Some("main.adoc".to_owned()), 4))
        );
        assert_eq!(
            source_map.original_file_and_line(7),
            Some(SourceLine::new(Some("main.adoc".to_owned()), 5))
        );
    }

    #[test]
    fn include_directive_at_start() {
        let source = "include::header.adoc[]\n\n= Document Title\n\nContent here.";

        let handler =
            InlineFileHandler::from_pairs([("header.adoc", ":author: John Doe\n:version: 1.0")]);

        let parser = Parser::default()
            .with_safe_mode(SafeMode::Server)
            .with_primary_file_name("main.adoc")
            .with_include_file_handler(handler);

        let (processed_source, source_map, _warnings, _includes) = preprocess(source, &parser);

        assert_eq!(
            processed_source,
            ":author: John Doe\n:version: 1.0\n\n= Document Title\n\nContent here.\n"
        );

        assert_eq!(
            source_map.original_file_and_line(1),
            Some(SourceLine::new_included(Some("header.adoc".to_owned()), 1))
        );
        assert_eq!(
            source_map.original_file_and_line(2),
            Some(SourceLine::new_included(Some("header.adoc".to_owned()), 2))
        );
        assert_eq!(
            source_map.original_file_and_line(3),
            Some(SourceLine::new(Some("main.adoc".to_owned()), 2))
        );
        assert_eq!(
            source_map.original_file_and_line(4),
            Some(SourceLine::new(Some("main.adoc".to_owned()), 3))
        );
        assert_eq!(
            source_map.original_file_and_line(5),
            Some(SourceLine::new(Some("main.adoc".to_owned()), 4))
        );
        assert_eq!(
            source_map.original_file_and_line(6),
            Some(SourceLine::new(Some("main.adoc".to_owned()), 5))
        );
    }

    // Regression test for #131: a three-level include where the middle file
    // lives in a subdirectory must resolve the *inner* include relative to
    // that subdirectory (its own containing file's directory), not relative
    // to the top-level document's directory. `InlineFileHandler` (used by the
    // other tests in this module) ignores `source` entirely, so it can't
    // exercise this; this handler instead mimics a filesystem-backed one by
    // joining a relative `target` onto the directory of `source`, the way
    // `FsIncludeFileHandler` (the crate's `html5` consumer's handler) does.
    // Before the fix, the innermost include's `source` names the target as
    // written in the *outer* file's directive (`subdir/middle-include.adoc`)
    // rather than the middle file's own path
    // (`fixtures/subdir/middle-include.adoc`), so this join lands on the
    // wrong key and the include is left unresolved.
    #[test]
    fn nested_include_in_subdirectory_resolves_relative_to_its_own_file() {
        #[derive(Debug)]
        struct RecordingHandler {
            calls: std::sync::Mutex<Vec<(Option<String>, String)>>,
        }

        impl IncludeFileHandler for RecordingHandler {
            fn resolve_target(&self, context: &IncludeContext<'_>) -> IncludeResolution {
                let source = context.source();
                let target = context.target();
                self.calls
                    .lock()
                    .unwrap()
                    .push((source.map(str::to_owned), target.to_owned()));

                let dir = source.and_then(|s| s.rfind('/').map(|i| &s[..i]));
                let path = match dir {
                    Some(dir) => format!("{dir}/{target}"),
                    None => target.to_owned(),
                };

                let content = match path.as_str() {
                    "fixtures/outer-include.adoc" => {
                        "first line of outer\n\ninclude::subdir/middle-include.adoc[]\n\nlast line of outer"
                    }
                    "fixtures/subdir/middle-include.adoc" => {
                        "first line of middle\n\ninclude::inner-include.adoc[]\n\nlast line of middle"
                    }
                    "fixtures/subdir/inner-include.adoc" => {
                        "first line of inner\n\nlast line of inner"
                    }
                    _ => return IncludeResolution::NotFound,
                };
                IncludeResolution::Found(IncludeContent::new(content))
            }
        }

        let handler = RecordingHandler {
            calls: std::sync::Mutex::new(Vec::new()),
        };
        let parser = Parser::default()
            .with_safe_mode(SafeMode::Server)
            .with_include_file_handler(handler);

        let (processed_source, _source_map, _warnings, _includes) =
            preprocess("include::fixtures/outer-include.adoc[]", &parser);

        assert_eq!(
            processed_source,
            "first line of outer\n\nfirst line of middle\n\nfirst line of inner\n\nlast line of inner\n\nlast line of middle\n\nlast line of outer\n"
        );
    }

    #[test]
    fn first_level_include_is_not_joined_against_the_primary_documents_own_directory() {
        // Regression test for
        // https://github.com/asciidoc-rs/asciidoc-parser/issues/1157: a
        // first-level include (one written directly in the primary
        // document, not nested inside another include) must record its
        // target as given/joined relative to the primary document — e.g.
        // `partials/section.adoc` — not resolved against the *primary
        // document's own* directory (which would turn it into
        // `docs/partials/section.adoc`, or an absolute filesystem path if
        // the primary document's name were one), matching Asciidoctor's
        // sourcemap.
        let source = "= Document Title\n\ninclude::partials/section.adoc[]";

        let handler =
            InlineFileHandler::from_pairs([("partials/section.adoc", "== Section\n\nParagraph.")]);

        let parser = Parser::default()
            .with_safe_mode(SafeMode::Server)
            .with_primary_file_name("docs/doc.adoc")
            .with_include_file_handler(handler);

        let (processed_source, source_map, _warnings, _includes) = preprocess(source, &parser);

        assert_eq!(
            processed_source,
            "= Document Title\n\n== Section\n\nParagraph.\n"
        );

        assert_eq!(
            source_map.original_file_and_line(3),
            Some(SourceLine::new_included(
                Some("partials/section.adoc".to_owned()),
                1
            ))
        );
        assert_eq!(
            source_map.original_file_and_line(5),
            Some(SourceLine::new_included(
                Some("partials/section.adoc".to_owned()),
                3
            ))
        );
    }

    #[test]
    fn include_directive_at_start_secure_mode() {
        // In secure mode (the default) the include directive on the very first
        // line of a named primary file is converted to a link. Because no
        // earlier line has been emitted yet, this is where the source map is
        // first anchored to the including file, so output line 1 must map back
        // to `main.adoc` line 1 (not an anonymous `None` file).
        let source = "include::header.adoc[]\n\n= Document Title\n\nContent here.";

        let handler = InlineFileHandler::from_pairs([("header.adoc", "SHOULD NOT APPEAR")]);

        let parser = Parser::default()
            .with_primary_file_name("main.adoc")
            .with_include_file_handler(handler);

        let (processed_source, source_map, _warnings, _includes) = preprocess(source, &parser);

        // The include is converted to a link; the handler is never consulted.
        assert_eq!(
            processed_source,
            "link:header.adoc[role=include]\n\n= Document Title\n\nContent here.\n"
        );

        assert_eq!(
            source_map.original_file_and_line(1),
            Some(SourceLine::new(Some("main.adoc".to_owned()), 1))
        );
        assert_eq!(
            source_map.original_file_and_line(2),
            Some(SourceLine::new(Some("main.adoc".to_owned()), 2))
        );
        assert_eq!(
            source_map.original_file_and_line(3),
            Some(SourceLine::new(Some("main.adoc".to_owned()), 3))
        );
    }

    #[test]
    fn include_directive_after_content_secure_mode() {
        // Companion to `include_directive_at_start_secure_mode`: here the
        // include directive is preceded by ordinary content, so the source map
        // has already been anchored to the including file by the time the
        // directive is reached. The secure-mode branch must therefore *not*
        // re-anchor it; the include is still converted to a link and the 1:1
        // mapping back to `main.adoc` is preserved across the directive.
        let source = "= Document Title\n\nSome content.\n\ninclude::header.adoc[]\n\nMore content.";

        let handler = InlineFileHandler::from_pairs([("header.adoc", "SHOULD NOT APPEAR")]);

        let parser = Parser::default()
            .with_primary_file_name("main.adoc")
            .with_include_file_handler(handler);

        let (processed_source, source_map, _warnings, _includes) = preprocess(source, &parser);

        // The include is converted to a link; the handler is never consulted.
        assert_eq!(
            processed_source,
            "= Document Title\n\nSome content.\n\nlink:header.adoc[role=include]\n\nMore content.\n"
        );

        // The include-turned-link maps back to its own line in `main.adoc`, and
        // the surrounding content keeps its 1:1 mapping.
        assert_eq!(
            source_map.original_file_and_line(4),
            Some(SourceLine::new(Some("main.adoc".to_owned()), 4))
        );
        assert_eq!(
            source_map.original_file_and_line(5),
            Some(SourceLine::new(Some("main.adoc".to_owned()), 5))
        );
        assert_eq!(
            source_map.original_file_and_line(6),
            Some(SourceLine::new(Some("main.adoc".to_owned()), 6))
        );
    }

    #[test]
    fn nested_includes() {
        let source =
            "= Document Title\n\ninclude::chapter1.adoc[]\n\n(a little more of root document)";

        let handler = InlineFileHandler::from_pairs([
            (
                "chapter1.adoc",
                "== Chapter 1\n\ninclude::section1.adoc[]\n\n(a little more of chapter 1)",
            ),
            ("section1.adoc", "=== Section 1\n\nContent here."),
        ]);

        let parser = Parser::default()
            .with_safe_mode(SafeMode::Server)
            .with_primary_file_name("main.adoc")
            .with_include_file_handler(handler);

        let (processed_source, source_map, _warnings, _includes) = preprocess(source, &parser);

        assert_eq!(
            processed_source,
            "= Document Title\n\n== Chapter 1\n\n=== Section 1\n\nContent here.\n\n(a little more of chapter 1)\n\n(a little more of root document)\n"
        );

        assert_eq!(
            source_map.original_file_and_line(1),
            Some(SourceLine::new(Some("main.adoc".to_owned()), 1))
        );
        assert_eq!(
            source_map.original_file_and_line(2),
            Some(SourceLine::new(Some("main.adoc".to_owned()), 2))
        );
        assert_eq!(
            source_map.original_file_and_line(3),
            Some(SourceLine::new_included(
                Some("chapter1.adoc".to_owned()),
                1
            ))
        );
        assert_eq!(
            source_map.original_file_and_line(4),
            Some(SourceLine::new_included(
                Some("chapter1.adoc".to_owned()),
                2
            ))
        );
        assert_eq!(
            source_map.original_file_and_line(5),
            Some(SourceLine::new_included(
                Some("section1.adoc".to_owned()),
                1
            ))
        );
        assert_eq!(
            source_map.original_file_and_line(6),
            Some(SourceLine::new_included(
                Some("section1.adoc".to_owned()),
                2
            ))
        );
        assert_eq!(
            source_map.original_file_and_line(7),
            Some(SourceLine::new_included(
                Some("section1.adoc".to_owned()),
                3
            ))
        );
        assert_eq!(
            source_map.original_file_and_line(8),
            Some(SourceLine::new_included(
                Some("chapter1.adoc".to_owned()),
                4
            ))
        );
        assert_eq!(
            source_map.original_file_and_line(9),
            Some(SourceLine::new_included(
                Some("chapter1.adoc".to_owned()),
                5
            ))
        );
        assert_eq!(
            source_map.original_file_and_line(10),
            Some(SourceLine::new(Some("main.adoc".to_owned()), 4))
        );
    }

    #[test]
    fn include_with_missing_file() {
        let source = "= Document Title\n\ninclude::missing.adoc[]\n\nMore content.";

        // Handler doesn't provide missing.adoc.
        let handler = InlineFileHandler::from_pairs([("other.adoc", "Other content")]);

        let parser = Parser::default()
            .with_safe_mode(SafeMode::Server)
            .with_primary_file_name("main.adoc")
            .with_include_file_handler(handler);

        let (processed_source, source_map, warnings, _includes) = preprocess(source, &parser);

        assert_eq!(
            processed_source,
            "= Document Title\n\nUnresolved directive in main.adoc - include::missing.adoc[]\n\nMore content.\n"
        );

        // A warning is recorded for the unresolved include, pointing at the
        // "Unresolved directive" text in the output.
        assert_eq!(warnings.len(), 1);
        assert_eq!(
            warnings[0].warning,
            WarningKind::IncludeFileNotFound {
                target: "missing.adoc".to_owned()
            }
        );
        assert_eq!(
            &processed_source[warnings[0].offset..warnings[0].offset + warnings[0].len],
            "Unresolved directive in main.adoc - include::missing.adoc[]"
        );

        assert_eq!(
            source_map.original_file_and_line(1),
            Some(SourceLine::new(Some("main.adoc".to_owned()), 1))
        );
        assert_eq!(
            source_map.original_file_and_line(2),
            Some(SourceLine::new(Some("main.adoc".to_owned()), 2))
        );
        assert_eq!(
            source_map.original_file_and_line(3),
            Some(SourceLine::new(Some("main.adoc".to_owned()), 3))
        );
        assert_eq!(
            source_map.original_file_and_line(4),
            Some(SourceLine::new(Some("main.adoc".to_owned()), 4))
        );
    }

    #[test]
    fn empty_file_with_include() {
        let source = "include::entire-doc.adoc[]";

        let handler = InlineFileHandler::from_pairs([(
            "entire-doc.adoc",
            "= Full Document\n\n== Chapter 1\n\nContent here.",
        )]);

        let parser = Parser::default()
            .with_safe_mode(SafeMode::Server)
            .with_primary_file_name("main.adoc")
            .with_include_file_handler(handler);

        let (processed_source, source_map, _warnings, _includes) = preprocess(source, &parser);

        assert_eq!(
            processed_source,
            "= Full Document\n\n== Chapter 1\n\nContent here.\n"
        );

        // Since the main file only contains an include directive,
        // all content comes from the included file.
        assert_eq!(
            source_map.original_file_and_line(1),
            Some(SourceLine::new_included(
                Some("entire-doc.adoc".to_owned()),
                1
            ))
        );
    }

    #[test]
    fn no_include_handler() {
        let source = "= Document Title\n\ninclude::missing.adoc[]\n\nMore content.";

        // NOTE: No include file handler provided.
        let parser = Parser::default()
            .with_safe_mode(SafeMode::Server)
            .with_primary_file_name("main.adoc");

        let (processed_source, source_map, warnings, _includes) = preprocess(source, &parser);

        assert_eq!(
            processed_source,
            "= Document Title\n\nUnresolved directive in main.adoc - include::missing.adoc[]\n\nMore content.\n"
        );

        // With no handler at all, the include is likewise unresolved and
        // warned.
        assert_eq!(warnings.len(), 1);
        assert_eq!(
            warnings[0].warning,
            WarningKind::IncludeFileNotFound {
                target: "missing.adoc".to_owned()
            }
        );

        assert_eq!(
            source_map.original_file_and_line(1),
            Some(SourceLine::new(Some("main.adoc".to_owned()), 1))
        );
        assert_eq!(
            source_map.original_file_and_line(2),
            Some(SourceLine::new(Some("main.adoc".to_owned()), 2))
        );
        assert_eq!(
            source_map.original_file_and_line(3),
            Some(SourceLine::new(Some("main.adoc".to_owned()), 3))
        );
        assert_eq!(
            source_map.original_file_and_line(4),
            Some(SourceLine::new(Some("main.adoc".to_owned()), 4))
        );
    }

    #[test]
    fn asciidoc_file_recognition() {
        use super::is_asciidoc_file;

        // Recognized AsciiDoc extensions.
        assert!(is_asciidoc_file("foo.asciidoc"));
        assert!(is_asciidoc_file("foo.adoc"));
        assert!(is_asciidoc_file("foo.ad"));
        assert!(is_asciidoc_file("foo.asc"));
        assert!(is_asciidoc_file("foo.txt"));
        assert!(is_asciidoc_file("path/to/foo.adoc"));
        assert!(is_asciidoc_file("a.b.adoc"));

        // Not AsciiDoc.
        assert!(!is_asciidoc_file("foo.csv"));
        assert!(!is_asciidoc_file("foo.rb"));
        assert!(!is_asciidoc_file("path/to/data.csv"));
        assert!(!is_asciidoc_file("foo")); // no extension
        assert!(!is_asciidoc_file("foo.ADOC")); // case-sensitive
        assert!(!is_asciidoc_file(".adoc")); // hidden file, no stem
    }

    #[test]
    fn asciidoc_include_processes_nested_directives() {
        // An included AsciiDoc file is run through the preprocessor, so a
        // nested include within it is expanded.
        let source = "include::outer.adoc[]";

        let handler = InlineFileHandler::from_pairs([
            ("outer.adoc", "Top.\ninclude::inner.adoc[]"),
            ("inner.adoc", "Nested."),
        ]);

        let parser = Parser::default()
            .with_safe_mode(SafeMode::Server)
            .with_primary_file_name("main.adoc")
            .with_include_file_handler(handler);

        let (processed_source, _source_map, _warnings, _includes) = preprocess(source, &parser);

        assert_eq!(processed_source, "Top.\nNested.\n");
    }

    #[test]
    fn non_asciidoc_include_merged_verbatim() {
        // A non-AsciiDoc file (here `.csv`) is merged verbatim: a nested
        // include directive within it is left as literal text, not
        // expanded.
        let source = "include::data.csv[]";

        let handler = InlineFileHandler::from_pairs([
            ("data.csv", "a,b\ninclude::inner.adoc[]"),
            ("inner.adoc", "SHOULD NOT APPEAR"),
        ]);

        let parser = Parser::default()
            .with_safe_mode(SafeMode::Server)
            .with_primary_file_name("main.adoc")
            .with_include_file_handler(handler);

        let (processed_source, source_map, warnings, _includes) = preprocess(source, &parser);

        assert_eq!(processed_source, "a,b\ninclude::inner.adoc[]\n");
        assert!(warnings.is_empty());

        // The verbatim content maps back to the non-AsciiDoc file's lines.
        assert_eq!(
            source_map.original_file_and_line(1),
            Some(SourceLine::new_included(Some("data.csv".to_owned()), 1))
        );
        assert_eq!(
            source_map.original_file_and_line(2),
            Some(SourceLine::new_included(Some("data.csv".to_owned()), 2))
        );
    }

    #[test]
    fn non_asciidoc_include_in_body_tracks_header_state() {
        // A non-AsciiDoc include placed in the document body (so the
        // preprocessor is past the header) whose content includes a
        // blank line exercises the verbatim path's header-state updates
        // for both blank and non-blank lines.
        let source = "Body.\n\ninclude::data.csv[]";

        let handler = InlineFileHandler::from_pairs([("data.csv", "row one\n\nrow two")]);

        let parser = Parser::default()
            .with_safe_mode(SafeMode::Server)
            .with_primary_file_name("main.adoc")
            .with_include_file_handler(handler);

        let (processed_source, _source_map, _warnings, _includes) = preprocess(source, &parser);

        assert_eq!(processed_source, "Body.\n\nrow one\n\nrow two\n");
    }

    #[test]
    fn optional_shorthand_is_not_an_option_of_an_include() {
        // Asciidoctor reads only the named form.
        for directive in [
            "include::missing.adoc[%optional]",
            "include::{missing}.adoc[%optional]",
        ] {
            let parser = Parser::default()
                .with_safe_mode(SafeMode::Server)
                .with_intrinsic_attribute(
                    "attribute-missing",
                    "warn",
                    ModificationContext::Anywhere,
                )
                .with_primary_file_name("main.adoc");

            let (output, _source_map, warnings, _includes) = preprocess(directive, &parser);

            assert_eq!(
                output,
                format!("Unresolved directive in main.adoc - {directive}\n")
            );
            assert_eq!(warnings.len(), 1, "{directive}: {warnings:?}");
        }
    }

    #[test]
    fn optional_include_dropped_with_info_diagnostic() {
        // `opts=optional` drops an unresolved include with no output text and
        // only an info-level diagnostic, while keeping the source map aligned
        // for the lines that follow.
        let source = "Before.\n\ninclude::missing.adoc[opts=optional]\n\nAfter.";

        // Handler doesn't provide missing.adoc.
        let handler = InlineFileHandler::from_pairs([("other.adoc", "Other content")]);

        let parser = Parser::default()
            .with_safe_mode(SafeMode::Server)
            .with_primary_file_name("main.adoc")
            .with_include_file_handler(handler);

        let (processed_source, source_map, warnings, _includes) = preprocess(source, &parser);

        // The directive line is gone; no "Unresolved directive" text is
        // inserted.
        assert_eq!(processed_source, "Before.\n\n\nAfter.\n");

        assert_eq!(warnings.len(), 1);
        assert_eq!(
            warnings[0].warning,
            WarningKind::OptionalIncludeFileNotFound {
                target: "missing.adoc".to_owned()
            }
        );
        assert_eq!(
            warnings[0].origin,
            Some(SourceLine::new(Some("main.adoc".to_owned()), 3))
        );

        assert_eq!(
            source_map.original_file_and_line(1),
            Some(SourceLine::new(Some("main.adoc".to_owned()), 1)) // Before.
        );
        assert_eq!(
            source_map.original_file_and_line(4),
            Some(SourceLine::new(Some("main.adoc".to_owned()), 5)) // After.
        );
    }

    /// A parser that resolves `partial.adoc` (and nothing else) with
    /// `attribute-missing` set to `mode`.
    fn parser_with_attribute_missing(mode: &str) -> Parser {
        Parser::default()
            .with_safe_mode(SafeMode::Server)
            .with_primary_file_name("main.adoc")
            .with_intrinsic_attribute("attribute-missing", mode, ModificationContext::Anywhere)
            .with_include_file_handler(InlineFileHandler::from_pairs([(
                "partial.adoc",
                "Included content.",
            )]))
    }

    #[test]
    fn include_target_with_missing_attribute_is_skipped_by_default() {
        // The default `attribute-missing=skip` mode keeps the reference literal
        // and still consults the include file handler, which reports no such
        // file.
        let source = "Before.\n\ninclude::{foodir}/partial.adoc[]\n\nAfter.";

        let (processed_source, _source_map, warnings, _includes) =
            preprocess(source, &parser_with_attribute_missing("skip"));

        assert_eq!(
            processed_source,
            "Before.\n\nUnresolved directive in main.adoc - include::{foodir}/partial.adoc[]\n\nAfter.\n"
        );

        assert_eq!(warnings.len(), 1);

        assert_eq!(
            warnings[0].warning,
            WarningKind::IncludeFileNotFound {
                target: "{foodir}/partial.adoc".to_owned()
            }
        );
    }

    #[test]
    fn include_target_with_missing_attribute_is_dropped_under_drop_line() {
        // `attribute-missing=drop-line` drops the entire directive line:
        // nothing is emitted in its place, only an info-level diagnostic
        // is recorded, and the include file handler is never consulted. The
        // source map stays aligned for the lines that follow. See issue #776.
        let source = "Before.\n\ninclude::{foodir}/partial.adoc[]\n\nAfter.";

        let (processed_source, source_map, warnings, _includes) =
            preprocess(source, &parser_with_attribute_missing("drop-line"));

        assert_eq!(processed_source, "Before.\n\n\nAfter.\n");

        assert_eq!(warnings.len(), 1);
        assert_eq!(
            warnings[0].warning,
            WarningKind::IncludeLineDroppedDueToMissingAttribute {
                directive: "include::{foodir}/partial.adoc[]".to_owned()
            }
        );
        assert_eq!(
            warnings[0].origin,
            Some(SourceLine::new(Some("main.adoc".to_owned()), 3))
        );

        assert_eq!(
            source_map.original_file_and_line(1),
            Some(SourceLine::new(Some("main.adoc".to_owned()), 1)) // Before.
        );

        assert_eq!(
            source_map.original_file_and_line(4),
            Some(SourceLine::new(Some("main.adoc".to_owned()), 5)) // After.
        );
    }

    #[test]
    fn include_target_with_missing_attribute_is_dropped_at_secure_safe_mode() {
        // The `attribute-missing` policy is applied before the safe-mode link
        // conversion, so a dropped directive does not become a link either
        // (matching Asciidoctor).
        let source = "Before.\n\ninclude::{foodir}/partial.adoc[]\n\nAfter.";

        let parser = Parser::default()
            .with_primary_file_name("main.adoc")
            .with_intrinsic_attribute(
                "attribute-missing",
                "drop-line",
                ModificationContext::Anywhere,
            );

        let (processed_source, _source_map, warnings, _includes) = preprocess(source, &parser);

        assert_eq!(processed_source, "Before.\n\n\nAfter.\n");

        assert_eq!(warnings.len(), 1);
        assert_eq!(
            warnings[0].warning,
            WarningKind::IncludeLineDroppedDueToMissingAttribute {
                directive: "include::{foodir}/partial.adoc[]".to_owned()
            }
        );
        assert_eq!(
            warnings[0].origin,
            Some(SourceLine::new(Some("main.adoc".to_owned()), 3))
        );
    }

    #[test]
    fn include_target_with_missing_attribute_warns_under_warn() {
        // `attribute-missing=warn` leaves the "Unresolved directive" message in
        // place of the directive and records a warning naming the whole
        // directive (Asciidoctor maps `warn` to `drop-line` when substituting
        // an include target, so the target is emptied and never
        // resolved).
        let source = "Before.\n\ninclude::{foodir}/partial.adoc[]\n\nAfter.";

        let (processed_source, _source_map, warnings, _includes) =
            preprocess(source, &parser_with_attribute_missing("warn"));

        assert_eq!(
            processed_source,
            "Before.\n\nUnresolved directive in main.adoc - include::{foodir}/partial.adoc[]\n\nAfter.\n"
        );

        assert_eq!(warnings.len(), 1);

        assert_eq!(
            warnings[0].warning,
            WarningKind::IncludeDroppedDueToMissingAttribute {
                directive: "include::{foodir}/partial.adoc[]".to_owned()
            }
        );
    }

    #[test]
    fn optional_include_target_with_missing_attribute_is_dropped_under_warn() {
        // `opts=optional` suppresses the "Unresolved directive" text, and turns
        // the warning that `warn` would otherwise produce into an info-level
        // diagnostic.
        let source = "Before.\n\ninclude::{foodir}/partial.adoc[opts=optional]\n\nAfter.";

        let (processed_source, _source_map, warnings, _includes) =
            preprocess(source, &parser_with_attribute_missing("warn"));

        assert_eq!(processed_source, "Before.\n\n\nAfter.\n");

        assert_eq!(warnings.len(), 1);
        assert_eq!(
            warnings[0].warning,
            WarningKind::OptionalIncludeDroppedDueToMissingAttribute {
                directive: "include::{foodir}/partial.adoc[opts=optional]".to_owned()
            }
        );
        assert_eq!(
            warnings[0].origin,
            Some(SourceLine::new(Some("main.adoc".to_owned()), 3))
        );
    }

    #[test]
    fn include_target_with_missing_attribute_is_still_resolved_under_drop() {
        // `attribute-missing=drop` removes only the reference, so a target that
        // is otherwise complete still resolves and the include is expanded.
        let source = "Before.\n\ninclude::{foodir}partial.adoc[]\n\nAfter.";

        let (processed_source, _source_map, warnings, _includes) =
            preprocess(source, &parser_with_attribute_missing("drop"));

        assert_eq!(processed_source, "Before.\n\nIncluded content.\n\nAfter.\n");

        assert!(warnings.is_empty());
    }

    #[test]
    fn escaped_include_directive() {
        // An escaped include directive is not processed. The leading backslash
        // is stripped and the remainder is emitted literally (matching
        // Asciidoctor).
        let source = "Before.\n\n\\include::partial.adoc[]\n\nAfter.";

        let handler = InlineFileHandler::from_pairs([("partial.adoc", "SHOULD NOT APPEAR")]);

        let parser = Parser::default()
            .with_safe_mode(SafeMode::Server)
            .with_primary_file_name("main.adoc")
            .with_include_file_handler(handler);

        let (processed_source, source_map, _warnings, _includes) = preprocess(source, &parser);

        assert_eq!(
            processed_source,
            "Before.\n\ninclude::partial.adoc[]\n\nAfter.\n"
        );

        assert_eq!(
            source_map.original_file_and_line(3),
            Some(SourceLine::new(Some("main.adoc".to_owned()), 3))
        );
    }

    #[test]
    fn escaped_include_directive_without_primary_file() {
        // The backslash is stripped even when there is no primary file name
        // (and thus no include handler) so the escape behaves
        // identically.
        let source = "\\include::partial.adoc[]";
        let parser = Parser::default();
        let (processed_source, _source_map, _warnings, _includes) = preprocess(source, &parser);
        assert_eq!(processed_source, "include::partial.adoc[]\n");
    }

    #[test]
    fn escaped_non_directive_is_unchanged() {
        // A backslash followed by something that is not a valid include
        // directive (here, no attribute brackets) is left untouched.
        let source = "\\include::partial.adoc";
        let parser = Parser::default().with_primary_file_name("main.adoc");
        let (processed_source, _source_map, _warnings, _includes) = preprocess(source, &parser);
        assert_eq!(processed_source, "\\include::partial.adoc\n");
    }

    #[test]
    fn double_backslash_include_is_unchanged() {
        // Only a single leading backslash is treated as an escape; a double
        // backslash is left as-is.
        let source = "\\\\include::partial.adoc[]";
        let parser = Parser::default().with_primary_file_name("main.adoc");
        let (processed_source, _source_map, _warnings, _includes) = preprocess(source, &parser);
        assert_eq!(processed_source, "\\\\include::partial.adoc[]\n");
    }

    #[test]
    fn multiple_includes_same_line() {
        let source = "include::part1.adoc[] include::part2.adoc[]";

        let handler = InlineFileHandler::from_pairs([
            ("part1.adoc", "First part"),
            ("part2.adoc", "Second part"),
        ]);

        let parser = Parser::default()
            .with_safe_mode(SafeMode::Server)
            .with_primary_file_name("main.adoc")
            .with_include_file_handler(handler);

        let (processed_source, source_map, _warnings, _includes) = preprocess(source, &parser);

        assert_eq!(
            processed_source,
            "include::part1.adoc[] include::part2.adoc[]\n"
        );
        assert_eq!(
            source_map.original_file_and_line(1),
            Some(SourceLine::new(Some("main.adoc".to_owned()), 1))
        );
    }

    #[test]
    fn attribute_substitution_in_include_target() {
        let source =
            ":fixturesdir: fixtures\n:ext: adoc\n\ninclude::{fixturesdir}/include-file.{ext}[]";

        let handler = InlineFileHandler::from_pairs([(
            "fixtures/include-file.adoc",
            "This is included content.",
        )]);

        let parser = Parser::default()
            .with_safe_mode(SafeMode::Server)
            .with_primary_file_name("main.adoc")
            .with_include_file_handler(handler);

        let (processed_source, source_map, _warnings, _includes) = preprocess(source, &parser);

        assert_eq!(
            processed_source,
            ":fixturesdir: fixtures\n:ext: adoc\n\nThis is included content.\n"
        );

        assert_eq!(
            source_map.original_file_and_line(1),
            Some(SourceLine::new(Some("main.adoc".to_owned()), 1))
        );
        assert_eq!(
            source_map.original_file_and_line(2),
            Some(SourceLine::new(Some("main.adoc".to_owned()), 2))
        );
        assert_eq!(
            source_map.original_file_and_line(3),
            Some(SourceLine::new(Some("main.adoc".to_owned()), 3))
        );
        assert_eq!(
            source_map.original_file_and_line(4),
            Some(SourceLine::new_included(
                Some("fixtures/include-file.adoc".to_owned()),
                1
            ))
        );
    }

    #[test]
    fn dropped_include_attrlist_does_not_leak_counter_state() {
        // Checking `opts=optional` on a directive that is about to be dropped
        // means parsing its attribute list, which applies substitutions — so a
        // stateful expression such as `{counter:n}` is evaluated there. It
        // cannot be observed afterward: the preprocessor runs against a
        // throwaway clone of the parser, so every attribute and counter it
        // touches dies with that clone. The counter in the surviving paragraph
        // is therefore the first value of the sequence.
        let source = ":attribute-missing: warn\n\ninclude::{foodir}/partial.adoc[opts=optional,title={counter:n}]\n\nValue: {counter:n}.";

        let mut parser = Parser::default();
        let doc = parser.parse(source);

        assert_eq!(parser.attribute_value("n"), InterpretedValue::Value("1"));

        let rendered: Vec<_> = doc
            .child_blocks()
            .filter_map(|b| b.rendered_content())
            .collect();

        assert_eq!(rendered, vec!["Value: 1."]);
    }

    #[test]
    fn include_target_with_brace_that_is_not_an_attribute_reference() {
        // A `{` that doesn't open a well-formed attribute reference gets past
        // the fast path but matches nothing, so the target is used verbatim —
        // and it is not treated as a missing reference under any
        // `attribute-missing` policy.
        let source = "include::{}partial.adoc[]";

        let handler =
            InlineFileHandler::from_pairs([("{}partial.adoc", "Brace in the file name.")]);

        let parser = Parser::default()
            .with_safe_mode(SafeMode::Server)
            .with_primary_file_name("main.adoc")
            .with_intrinsic_attribute(
                "attribute-missing",
                "drop-line",
                ModificationContext::Anywhere,
            )
            .with_include_file_handler(handler);

        let (processed_source, _source_map, warnings, _includes) = preprocess(source, &parser);

        assert_eq!(processed_source, "Brace in the file name.\n");
        assert!(warnings.is_empty());
    }

    #[test]
    fn multiple_attribute_substitution_in_include_target() {
        let source = ":dir: chapters\n:filename: intro\n:extension: adoc\n\ninclude::{dir}/{filename}.{extension}[]";

        let handler = InlineFileHandler::from_pairs([(
            "chapters/intro.adoc",
            "= Introduction\n\nWelcome to the guide.",
        )]);

        let parser = Parser::default()
            .with_safe_mode(SafeMode::Server)
            .with_primary_file_name("main.adoc")
            .with_include_file_handler(handler);

        let (processed_source, source_map, _warnings, _includes) = preprocess(source, &parser);

        assert_eq!(
            processed_source,
            ":dir: chapters\n:filename: intro\n:extension: adoc\n\n= Introduction\n\nWelcome to the guide.\n"
        );

        assert_eq!(
            source_map.original_file_and_line(5),
            Some(SourceLine::new_included(
                Some("chapters/intro.adoc".to_owned()),
                1
            ))
        );
        assert_eq!(
            source_map.original_file_and_line(6),
            Some(SourceLine::new_included(
                Some("chapters/intro.adoc".to_owned()),
                2
            ))
        );
        assert_eq!(
            source_map.original_file_and_line(7),
            Some(SourceLine::new_included(
                Some("chapters/intro.adoc".to_owned()),
                3
            ))
        );
    }

    #[test]
    fn missing_attribute_in_include_target() {
        let source = ":fixturesdir: fixtures\n\ninclude::{fixturesdir}/include-file.{missingext}[]";

        let handler = InlineFileHandler::from_pairs([
            (
                "fixtures/include-file.adoc",
                "This content won't be included.",
            ),
            ("fixtures/include-file.", "This shouldn't match either."),
        ]);

        let parser = Parser::default()
            .with_safe_mode(SafeMode::Server)
            .with_primary_file_name("main.adoc")
            .with_include_file_handler(handler);

        let (processed_source, source_map, _warnings, _includes) = preprocess(source, &parser);

        assert_eq!(
            processed_source,
            ":fixturesdir: fixtures\n\nUnresolved directive in main.adoc - include::{fixturesdir}/include-file.{missingext}[]\n"
        );

        assert_eq!(
            source_map.original_file_and_line(1),
            Some(SourceLine::new(Some("main.adoc".to_owned()), 1))
        );
        assert_eq!(
            source_map.original_file_and_line(2),
            Some(SourceLine::new(Some("main.adoc".to_owned()), 2))
        );
        assert_eq!(
            source_map.original_file_and_line(3),
            Some(SourceLine::new(Some("main.adoc".to_owned()), 3))
        );
    }

    #[test]
    fn escaped_attribute_reference_in_include_target_drops_backslash() {
        // An escaped reference (`\{missing}`) has its backslash removed during
        // preprocessing even when the attribute is unset, so the include target
        // resolves against the literal `{missing}` form rather than retaining
        // the backslash. This matches the content-substitution path and
        // Asciidoctor (see issue #667).
        let source = "include::pre\\{missing}post.adoc[]";

        let handler = InlineFileHandler::from_pairs([(
            "pre{missing}post.adoc",
            "Included via escaped literal target.",
        )]);

        let parser = Parser::default()
            .with_safe_mode(SafeMode::Server)
            .with_primary_file_name("main.adoc")
            .with_include_file_handler(handler);

        let (processed_source, _source_map, _warnings, _includes) = preprocess(source, &parser);

        assert_eq!(processed_source, "Included via escaped literal target.\n");
    }

    #[test]
    fn escaped_closing_brace_in_include_target_drops_backslash() {
        // A backslash before the closing brace (`{missing\}`) — or both braces
        // (`\{missing\}`) — escapes the reference the same way a leading
        // backslash does: every escaping backslash is removed and the reference
        // is left unexpanded, so the include target resolves against the
        // literal `{missing}` form. This matches the
        // content-substitution path and Asciidoctor.
        let source = "include::pre{missing\\}mid\\{missing\\}post.adoc[]";

        let handler = InlineFileHandler::from_pairs([(
            "pre{missing}mid{missing}post.adoc",
            "Included via escaped literal target.",
        )]);

        let parser = Parser::default()
            .with_safe_mode(SafeMode::Server)
            .with_primary_file_name("main.adoc")
            .with_include_file_handler(handler);

        let (processed_source, _source_map, _warnings, _includes) = preprocess(source, &parser);

        assert_eq!(processed_source, "Included via escaped literal target.\n");
    }

    #[test]
    fn attribute_substitution_with_nested_includes() {
        let source = ":basedir: content\n:format: adoc\n\ninclude::{basedir}/main.{format}[]";

        let handler = InlineFileHandler::from_pairs([
            (
                "content/main.adoc",
                ":partdir: parts\n\n== Main Chapter\n\ninclude::{partdir}/section1.{format}[]",
            ),
            (
                "parts/section1.adoc",
                "=== Section 1\n\nSection content here.",
            ),
        ]);

        let parser = Parser::default()
            .with_safe_mode(SafeMode::Server)
            .with_primary_file_name("main.adoc")
            .with_include_file_handler(handler);

        let (processed_source, source_map, _warnings, _includes) = preprocess(source, &parser);

        assert_eq!(
            processed_source,
            ":basedir: content\n:format: adoc\n\n:partdir: parts\n\n== Main Chapter\n\n=== Section 1\n\nSection content here.\n"
        );

        assert_eq!(
            source_map.original_file_and_line(8),
            Some(SourceLine::new_included(
                Some("content/parts/section1.adoc".to_owned()),
                1
            ))
        );
        assert_eq!(
            source_map.original_file_and_line(9),
            Some(SourceLine::new_included(
                Some("content/parts/section1.adoc".to_owned()),
                2
            ))
        );
        assert_eq!(
            source_map.original_file_and_line(10),
            Some(SourceLine::new_included(
                Some("content/parts/section1.adoc".to_owned()),
                3
            ))
        );
    }

    #[test]
    fn attribute_substitution_in_target_with_attrlist() {
        // The target is resolved via attribute substitution and a `tag`
        // attribute selects only the tagged region (the tag directive lines
        // themselves are discarded).
        let source = ":srcdir: examples\n:lang: java\n\ninclude::{srcdir}/hello.{lang}[tag=main]";

        let handler = InlineFileHandler::from_pairs([(
            "examples/hello.java",
            "// tag::main[]\npublic class Hello {}\n// end::main[]",
        )]);

        let parser = Parser::default()
            .with_safe_mode(SafeMode::Server)
            .with_primary_file_name("main.adoc")
            .with_include_file_handler(handler);

        let (processed_source, source_map, _warnings, _includes) = preprocess(source, &parser);

        assert_eq!(
            processed_source,
            ":srcdir: examples\n:lang: java\n\npublic class Hello {}\n"
        );

        assert_eq!(
            source_map.original_file_and_line(4),
            Some(SourceLine::new_included(
                Some("examples/hello.java".to_owned()),
                1
            ))
        );
    }

    #[test]
    fn attribute_substitution_with_multiline_attribute() {
        let source = ":longpath: very/long/path/to/some/ \\\nsubdirectory\n:ext: adoc\n\ninclude::{longpath}/file.{ext}[]";

        // A soft-wrap line continuation folds the ` \` marker, the newline, and
        // any ensuing indentation into a single space (see the
        // `wrap_values` spec test). So `{longpath}` correctly resolves
        // to "very/long/path/to/some/ subdirectory" *with* the space,
        // matching Asciidoctor. The space is inherent to soft wrapping,
        // not a stray artifact.
        let handler = InlineFileHandler::from_pairs([(
            "very/long/path/to/some/ subdirectory/file.adoc",
            "Multi-line attribute worked!",
        )]);

        let parser = Parser::default()
            .with_safe_mode(SafeMode::Server)
            .with_primary_file_name("main.adoc")
            .with_include_file_handler(handler);

        let (processed_source, source_map, _warnings, _includes) = preprocess(source, &parser);

        assert_eq!(
            processed_source,
            ":longpath: very/long/path/to/some/ \\\nsubdirectory\n:ext: adoc\n\nMulti-line attribute worked!\n"
        );

        assert_eq!(
            source_map.original_file_and_line(1),
            Some(SourceLine::new(Some("main.adoc".to_owned()), 1))
        );
        assert_eq!(
            source_map.original_file_and_line(2),
            Some(SourceLine::new(Some("main.adoc".to_owned()), 2))
        );
        assert_eq!(
            source_map.original_file_and_line(3),
            Some(SourceLine::new(Some("main.adoc".to_owned()), 3))
        );
        assert_eq!(
            source_map.original_file_and_line(4),
            Some(SourceLine::new(Some("main.adoc".to_owned()), 4))
        );
        assert_eq!(
            source_map.original_file_and_line(5),
            Some(SourceLine::new_included(
                Some("very/long/path/to/some/ subdirectory/file.adoc".to_owned()),
                1
            ))
        );
    }

    /// Preprocess `source` with a default (secure) parser and return only the
    /// resulting text, for the conditional-directive tests below.
    fn conditional_output(source: &str) -> String {
        let parser = Parser::default();
        let (output, _source_map, _warnings, _includes) = preprocess(source, &parser);
        output
    }

    #[test]
    fn ifdef_set_includes_content() {
        assert_eq!(
            conditional_output(":foo:\n\nifdef::foo[]\nkept\nendif::[]\n\ntail"),
            ":foo:\n\nkept\n\ntail\n"
        );
    }

    #[test]
    fn ifdef_unset_excludes_content() {
        assert_eq!(
            conditional_output("head\n\nifdef::foo[]\ndropped\nendif::[]\n\ntail"),
            "head\n\n\ntail\n"
        );
    }

    #[test]
    fn ifndef_unset_includes_content() {
        assert_eq!(
            conditional_output("head\n\nifndef::foo[]\nkept\nendif::[]"),
            "head\n\nkept\n"
        );
    }

    #[test]
    fn ifndef_set_excludes_content() {
        assert_eq!(
            conditional_output(":foo:\n\nifndef::foo[]\ndropped\nendif::[]\n\ntail"),
            ":foo:\n\n\ntail\n"
        );
    }

    #[test]
    fn ifdef_single_line_included() {
        assert_eq!(
            conditional_output(":foo:\n\nifdef::foo[kept on one line]"),
            ":foo:\n\nkept on one line\n"
        );
    }

    #[test]
    fn ifdef_with_a_space_in_the_target_is_not_a_directive() {
        // Asciidoctor's directive pattern allows no whitespace in the target,
        // so the line is ordinary text.
        assert_eq!(
            conditional_output(":a:\n\nifdef::a, b[spaced]\ntail"),
            ":a:\n\nifdef::a, b[spaced]\ntail\n"
        );
    }

    #[test]
    fn ifdef_single_line_excluded() {
        assert_eq!(
            conditional_output("head\n\nifdef::foo[dropped]\n\ntail"),
            "head\n\n\ntail\n"
        );
    }

    #[test]
    fn ifdef_single_line_processes_include_directive_in_brackets() {
        // A single-line conditional whose bracketed body is itself an include
        // directive processes the include (rather than emitting the directive
        // text literally), matching Asciidoctor.
        let handler = InlineFileHandler::from_pairs([("snippet.adoc", "snippet content\n")]);

        let parser = Parser::default()
            .with_safe_mode(SafeMode::Server)
            .with_primary_file_name("main.adoc")
            .with_include_file_handler(handler);

        let source = ":foo:\n\nifdef::foo[include::snippet.adoc[]]";
        let (output, source_map, _warnings, _includes) = preprocess(source, &parser);

        assert_eq!(output, ":foo:\n\nsnippet content\n");

        // The merged include content is attributed to the included file, so a
        // diagnostic in it points at the right source.
        assert_eq!(
            source_map.original_file_and_line(3),
            Some(SourceLine::new_included(Some("snippet.adoc".to_owned()), 1))
        );
    }

    #[test]
    fn ifdef_single_line_include_in_brackets_honors_rstrip() {
        // Asciidoctor right-trims the single-line body before re-reading it, so
        // a trailing space inside the brackets still leaves an include
        // directive the anchored pattern matches.
        let handler = InlineFileHandler::from_pairs([("snippet.adoc", "snippet content\n")]);

        let parser = Parser::default()
            .with_safe_mode(SafeMode::Server)
            .with_primary_file_name("main.adoc")
            .with_include_file_handler(handler);

        let source = ":foo:\n\nifdef::foo[include::snippet.adoc[]   ]";
        let (output, _source_map, _warnings, _includes) = preprocess(source, &parser);

        assert_eq!(output, ":foo:\n\nsnippet content\n");
    }

    #[test]
    fn ifdef_single_line_escaped_include_in_brackets_keeps_backslash() {
        // An *escaped* include in a single-line conditional body is emitted
        // literally with its backslash intact, matching Asciidoctor. Its reader
        // decrements the look-ahead — forcing the body to be re-read as an
        // include — only when the body starts with the unescaped `include::`,
        // so `\include::…` is left as written rather than being
        // unescaped the way a normal reader line is. A normal line
        // `\include::…` does drop the backslash; the two paths
        // legitimately differ.
        let handler = InlineFileHandler::from_pairs([("snippet.adoc", "snippet content\n")]);

        let parser = Parser::default()
            .with_safe_mode(SafeMode::Server)
            .with_primary_file_name("main.adoc")
            .with_include_file_handler(handler);

        let source = ":foo:\n\nifdef::foo[\\include::snippet.adoc[]]";
        let (output, _source_map, _warnings, _includes) = preprocess(source, &parser);

        assert_eq!(output, ":foo:\n\n\\include::snippet.adoc[]\n");
    }

    #[test]
    fn ifdef_single_line_include_in_brackets_becomes_link_when_secure() {
        // At `SafeMode::Secure` (the default) the include directive is
        // disabled, so the single-line body is rewritten to a link to
        // its target — the same rewrite a top-level include gets —
        // rather than being resolved.
        assert_eq!(
            conditional_output(":foo:\n\nifdef::foo[include::snippet.adoc[]]"),
            ":foo:\n\nlink:snippet.adoc[role=include]\n"
        );
    }

    #[test]
    fn comment_block_suppresses_conditional_directive() {
        // A conditional directive inside a `////` comment block is not
        // processed: the block's content is emitted verbatim so it parses as a
        // comment (see issue #810). `foo` is unset, so were the directive
        // processed, `hidden` would be dropped and the block corrupted.
        assert_eq!(
            conditional_output("////\nifdef::foo[]\nhidden\nendif::[]\n////\n\ntail"),
            "////\nifdef::foo[]\nhidden\nendif::[]\n////\n\ntail\n"
        );
    }

    #[test]
    fn longer_comment_delimiter_closes_only_on_exact_match() {
        // A comment block closes on a line matching its opening delimiter
        // exactly; a shorter run of slashes inside it is ordinary content.
        assert_eq!(
            conditional_output("/////\nifdef::foo[x]\n////\nstill in comment\n/////\ntail"),
            "/////\nifdef::foo[x]\n////\nstill in comment\n/////\ntail\n"
        );
    }

    #[test]
    fn comment_block_suppresses_include_expansion() {
        // An include directive inside a comment block is likewise left
        // untouched rather than expanded.
        let source = "////\ninclude::sub.adoc[]\n////\n\ntail";
        let handler = InlineFileHandler::from_pairs([("sub.adoc", "Included.")]);
        let parser = Parser::default()
            .with_safe_mode(SafeMode::Server)
            .with_primary_file_name("main.adoc")
            .with_include_file_handler(handler);

        let (output, _source_map, _warnings, _includes) = preprocess(source, &parser);
        assert_eq!(output, "////\ninclude::sub.adoc[]\n////\n\ntail\n");
    }

    #[test]
    fn comment_open_block_suppresses_conditional_directive() {
        // A `[comment]`-styled open block (`--`) is a comment block: a
        // directive within it is emitted verbatim.
        assert_eq!(
            conditional_output("[comment]\n--\nfirst\nifdef::foo[dropped]\nlast\n--\n\ntail"),
            "[comment]\n--\nfirst\nifdef::foo[dropped]\nlast\n--\n\ntail\n"
        );
    }

    #[test]
    fn comment_paragraph_suppresses_directive_after_first_line() {
        // In a `[comment]` paragraph the first line is still processed, but its
        // subsequent lines are raw (matching Asciidoctor's one-line
        // look-ahead). The directive on the second line is left untouched.
        assert_eq!(
            conditional_output("[comment]\nfirst line\nifdef::foo[dropped]\n\ntail"),
            "[comment]\nfirst line\nifdef::foo[dropped]\n\ntail\n"
        );
    }

    #[test]
    fn comment_style_carried_across_block_metadata() {
        // Block metadata (a title, then an anchor) may sit between the
        // `[comment]` line and the paragraph it styles. The comment style must
        // carry across that metadata so the paragraph's true first line is the
        // one processed and its later lines stay raw. Here the directive on the
        // paragraph's second line must be left untouched.
        assert_eq!(
            conditional_output(
                "[comment]\n.title\n[[id]]\nfirst line\nifdef::foo[dropped]\n\ntail"
            ),
            "[comment]\n.title\n[[id]]\nfirst line\nifdef::foo[dropped]\n\ntail\n"
        );
    }

    #[test]
    fn comment_style_cleared_after_comment_block_delimiter() {
        // A pending `[comment]` style consumed by a `////` block must not leak
        // into the block that follows it: the directive on the next paragraph's
        // second line must still be processed (here, expanded to `VISIBLE`).
        assert_eq!(
            conditional_output(":foo:\n\n[comment]\n////\nc\n////\n\nnext\nifdef::foo[VISIBLE]"),
            ":foo:\n\n[comment]\n////\nc\n////\n\nnext\nVISIBLE\n"
        );
    }

    #[test]
    fn later_style_overrides_comment_style() {
        // A positional style on a later attribute list (`[source]`) overrides
        // an earlier `[comment]`, so the block is a real listing and an
        // `include::` within it is processed rather than left raw.
        let source = "[comment]\n[source]\n----\ninclude::sub.adoc[]\n----\n";
        let handler = InlineFileHandler::from_pairs([("sub.adoc", "Included.")]);
        let parser = Parser::default()
            .with_safe_mode(SafeMode::Server)
            .with_primary_file_name("main.adoc")
            .with_include_file_handler(handler);

        let (output, _source_map, _warnings, _includes) = preprocess(source, &parser);
        assert_eq!(output, "[comment]\n[source]\n----\nIncluded.\n----\n");
    }

    #[test]
    fn non_style_attribute_list_keeps_comment_style() {
        // A bracketed line without a positional style (here a role-only
        // shorthand) is not a style override, so an earlier `[comment]` still
        // governs the block and the directive on the paragraph's later line
        // stays raw.
        assert_eq!(
            conditional_output("[comment]\n[.rolename]\nfirst line\nifdef::foo[dropped]\n\ntail"),
            "[comment]\n[.rolename]\nfirst line\nifdef::foo[dropped]\n\ntail\n"
        );
    }

    #[test]
    fn comment_style_carried_across_metadata_before_open_block() {
        // The same carry-across applies before a `[comment]` open block: a
        // title between `[comment]` and `--` must not stop the block
        // from being recognized as a comment.
        assert_eq!(
            conditional_output("[comment]\n.title\n--\nifdef::foo[dropped]\n--\n\ntail"),
            "[comment]\n.title\n--\nifdef::foo[dropped]\n--\n\ntail\n"
        );
    }

    #[test]
    fn ifdef_single_line_attribute_entry_is_applied() {
        // The attribute set inside the single-line directive is observed by the
        // following directive.
        assert_eq!(
            conditional_output(":foo:\n\nifdef::foo[:bar: yes]\nifdef::bar[bar is set]"),
            ":foo:\n\n:bar: yes\nbar is set\n"
        );
    }

    #[test]
    fn single_line_attribute_entry_preserves_attribute_context() {
        // Emitting an attribute-entry line via a single-line conditional must
        // not disable preprocessor attribute handling for the
        // immediately following line (as the main attribute-entry
        // handler leaves it enabled). Here the entry after the
        // directive must still be applied so the include target
        // that references it resolves.
        let source = ":flag:\n\nifdef::flag[:dir: sub]\n:file: {dir}/f\ninclude::{file}.adoc[]";

        let handler = InlineFileHandler::from_pairs([("sub/f.adoc", "Included.")]);

        let parser = Parser::default()
            .with_safe_mode(SafeMode::Server)
            .with_primary_file_name("main.adoc")
            .with_include_file_handler(handler);

        let (output, _source_map, warnings, _includes) = preprocess(source, &parser);

        assert!(output.contains("Included."), "output was: {output:?}");
        assert!(warnings.is_empty(), "unexpected warnings: {warnings:?}");
    }

    #[test]
    fn ifdef_or_combinator() {
        // Comma means "any set": one of the two attributes is enough.
        assert_eq!(
            conditional_output(":b:\n\nifdef::a,b[]\nkept\nendif::[]"),
            ":b:\n\nkept\n"
        );
        assert_eq!(
            conditional_output("head\n\nifdef::a,b[]\ndropped\nendif::[]"),
            "head\n\n"
        );
    }

    #[test]
    fn ifdef_and_combinator() {
        // Plus means "all set": both attributes are required.
        assert_eq!(
            conditional_output(":a:\n:b:\n\nifdef::a+b[]\nkept\nendif::[]"),
            ":a:\n:b:\n\nkept\n"
        );
        assert_eq!(
            conditional_output(":a:\n\nifdef::a+b[]\ndropped\nendif::[]"),
            ":a:\n\n"
        );
    }

    #[test]
    fn nested_conditionals() {
        // The inner directive is only evaluated when the outer one includes.
        assert_eq!(
            conditional_output(
                ":outer:\n:inner:\n\nifdef::outer[]\nA\nifdef::inner[]\nB\nendif::[]\nC\nendif::[]"
            ),
            ":outer:\n:inner:\n\nA\nB\nC\n"
        );
    }

    #[test]
    fn nested_conditional_inside_skipped_region_stays_skipped() {
        // When the outer condition is false the whole region is dropped even
        // though the inner condition would be true on its own.
        assert_eq!(
            conditional_output(
                ":inner:\n\nifdef::outer[]\nA\nifdef::inner[]\nB\nendif::[]\nC\nendif::[]\n\ntail"
            ),
            ":inner:\n\n\ntail\n"
        );
    }

    #[test]
    fn named_endif_matches_target() {
        assert_eq!(
            conditional_output(":foo:\n\nifdef::foo[]\nkept\nendif::foo[]"),
            ":foo:\n\nkept\n"
        );
    }

    #[test]
    fn ifeval_numeric_true() {
        assert_eq!(
            conditional_output("head\n\nifeval::[2 > 1]\nkept\nendif::[]"),
            "head\n\nkept\n"
        );
    }

    #[test]
    fn ifeval_numeric_false() {
        assert_eq!(
            conditional_output("head\n\nifeval::[1 > 2]\ndropped\nendif::[]\n\ntail"),
            "head\n\n\ntail\n"
        );
    }

    #[test]
    fn ifeval_attribute_reference() {
        assert_eq!(
            conditional_output("head\n\n:levels: 3\nifeval::[{levels} == 3]\nkept\nendif::[]"),
            "head\n\n:levels: 3\nkept\n"
        );
    }

    #[test]
    fn ifeval_string_comparison() {
        assert_eq!(
            conditional_output(
                ":backend: html5\n\nifeval::[\"{backend}\" == \"html5\"]\nkept\nendif::[]"
            ),
            ":backend: html5\n\nkept\n"
        );
        assert_eq!(
            conditional_output(
                ":backend: docbook5\n\nifeval::[\"{backend}\" == \"html5\"]\ndropped\nendif::[]"
            ),
            ":backend: docbook5\n\n"
        );
    }

    #[test]
    fn ifeval_type_mismatch_is_false() {
        // Comparing a number and a string with an ordering operator fails, so
        // the content is skipped.
        assert_eq!(
            conditional_output("head\n\nifeval::[1 < \"a\"]\ndropped\nendif::[]\n\ntail"),
            "head\n\n\ntail\n"
        );
    }

    #[test]
    fn escaped_conditional_directive_emitted_literally() {
        assert_eq!(
            conditional_output("head\n\n\\ifdef::foo[]\n\ntail"),
            "head\n\nifdef::foo[]\n\ntail\n"
        );
    }

    #[test]
    fn source_map_realigns_after_skipped_region() {
        // Lines dropped by a false conditional must not corrupt the mapping of
        // the lines that follow back to their original line numbers.
        let source = "l1\n\nifdef::foo[]\ndropped\ndropped\nendif::[]\n\nl8";
        let parser = Parser::default();
        let (output, source_map, _warnings, _includes) = preprocess(source, &parser);

        assert_eq!(output, "l1\n\n\nl8\n");

        // Output line 1 -> source line 1.
        assert_eq!(
            source_map.original_file_and_line(1),
            Some(SourceLine::new(None, 1))
        );

        // Output line 4 ("l8") -> source line 8.
        assert_eq!(
            source_map.original_file_and_line(4),
            Some(SourceLine::new(None, 8))
        );
    }

    #[test]
    fn ifeval_with_nonempty_target_is_malformed() {
        // `ifeval` requires an empty target; a non-empty one is malformed and
        // opens no conditional, so the following lines are emitted unchanged.
        assert_eq!(
            conditional_output("ifeval::foo[1 == 1]\nkept\nendif::[]"),
            "kept\n"
        );
    }

    #[test]
    fn ifdef_with_empty_target_is_malformed() {
        // `ifdef`/`ifndef` require a target; an empty one is malformed and
        // opens no conditional.
        assert_eq!(conditional_output("ifdef::[]\nkept\nendif::[]"), "kept\n");
    }

    #[test]
    fn ifeval_malformed_expression_is_dropped() {
        // An expression with no comparison operator cannot be parsed, so the
        // directive is malformed: it opens no conditional and the following
        // lines are emitted unchanged (the stray `endif::[]` is then unmatched
        // and simply discarded), matching Asciidoctor.
        assert_eq!(
            conditional_output("ifeval::[nonsense]\nkept\nendif::[]\n\ntail"),
            "kept\n\ntail\n"
        );
    }

    #[test]
    fn ifeval_coerces_trailing_text_to_integer() {
        // An unquoted value with no period coerces to its leading integer
        // (Ruby `String#to_i`), so `3x` becomes `3`.
        assert_eq!(
            conditional_output("ifeval::[3x == 3]\nkept\nendif::[]"),
            "kept\n"
        );
    }

    #[test]
    fn ifeval_coerces_trailing_text_to_float() {
        // An unquoted value containing a period coerces to its leading float
        // (Ruby `String#to_f`), so `1.5x` becomes `1.5`.
        assert_eq!(
            conditional_output("ifeval::[1.5x < 2]\nkept\nendif::[]"),
            "kept\n"
        );
    }

    #[test]
    fn ifeval_float_and_mixed_equality() {
        // Float/float and int/float equality.
        assert_eq!(
            conditional_output("ifeval::[1.5 == 1.5]\nkept\nendif::[]"),
            "kept\n"
        );
        assert_eq!(
            conditional_output("ifeval::[2 == 2.0]\nkept\nendif::[]"),
            "kept\n"
        );

        // Equality across incompatible value types is false.
        assert_eq!(
            conditional_output("ifeval::[1 == \"a\"]\ndropped\nendif::[]\n\ntail"),
            "\ntail\n"
        );
    }

    #[test]
    fn ifeval_float_and_string_ordering() {
        // Float/float, int/float, and string/string ordering.
        assert_eq!(
            conditional_output("ifeval::[1.5 < 2.5]\nkept\nendif::[]"),
            "kept\n"
        );
        assert_eq!(
            conditional_output("ifeval::[1 < 2.5]\nkept\nendif::[]"),
            "kept\n"
        );
        assert_eq!(
            conditional_output("ifeval::[\"a\" < \"b\"]\nkept\nendif::[]"),
            "kept\n"
        );

        // `>=` between two comparable values.
        assert_eq!(
            conditional_output("ifeval::[3 >= 3]\nkept\nendif::[]"),
            "kept\n"
        );
    }

    /// Preprocess an `include::sample.adoc[<attrs>]` directive whose target
    /// resolves to `content`, returning the resulting output text.
    fn include_output(attrs: &str, content: &'static str) -> String {
        let source = format!("include::sample.adoc[{attrs}]");
        let handler = InlineFileHandler::from_pairs([("sample.adoc", content)]);
        let parser = Parser::default()
            .with_safe_mode(SafeMode::Server)
            .with_primary_file_name("main.adoc")
            .with_include_file_handler(handler);
        preprocess(&source, &parser).0
    }

    const NUMBERED: &str = "one\ntwo\nthree\nfour\nfive";

    #[test]
    fn lines_single_range() {
        assert_eq!(include_output("lines=2..4", NUMBERED), "two\nthree\nfour\n");
    }

    #[test]
    fn lines_single_line() {
        assert_eq!(include_output("lines=3", NUMBERED), "three\n");
    }

    #[test]
    fn lines_multiple_ranges_semicolon() {
        assert_eq!(
            include_output("lines=1..2;4..5", NUMBERED),
            "one\ntwo\nfour\nfive\n"
        );
    }

    #[test]
    fn lines_multiple_ranges_comma() {
        // A comma-separated list arrives already unquoted from the attrlist.
        assert_eq!(
            include_output("lines=\"1,3,5\"", NUMBERED),
            "one\nthree\nfive\n"
        );
    }

    #[test]
    fn lines_open_ended_range() {
        assert_eq!(
            include_output("lines=3..-1", NUMBERED),
            "three\nfour\nfive\n"
        );
        assert_eq!(include_output("lines=3..", NUMBERED), "three\nfour\nfive\n");
    }

    const TAGGED: &str =
        "// tag::a[]\nalpha\n// tag::b[]\nbeta\n// end::b[]\ngamma\n// end::a[]\ndelta";

    #[test]
    fn tag_selects_region_and_drops_directives() {
        // The nested `b` region is inside `a`, so `tag=a` includes it too.
        assert_eq!(include_output("tag=a", TAGGED), "alpha\nbeta\ngamma\n");
    }

    #[test]
    fn tag_selects_nested_region_only() {
        assert_eq!(include_output("tag=b", TAGGED), "beta\n");
    }

    #[test]
    fn tags_exclude_nested_region() {
        assert_eq!(include_output("tags=a;!b", TAGGED), "alpha\ngamma\n");
    }

    #[test]
    fn tags_double_wildcard_drops_directive_lines() {
        // `**` keeps every line except the tag-directive lines.
        assert_eq!(
            include_output("tags=**", TAGGED),
            "alpha\nbeta\ngamma\ndelta\n"
        );
    }

    #[test]
    fn tags_negated_wildcard_selects_untagged_only() {
        // `!*` keeps only lines outside any tagged region.
        assert_eq!(include_output("tags=!*", TAGGED), "delta\n");
    }

    #[test]
    fn tags_single_wildcard_selects_all_regions() {
        // `*` keeps all tagged regions but not untagged lines.
        assert_eq!(include_output("tags=*", TAGGED), "alpha\nbeta\ngamma\n");
    }

    #[test]
    fn tags_repeated_name_takes_last_value_at_first_position() {
        // The later `!b` overrides the earlier `b`.
        assert_eq!(include_output("tags=a;b;!b", TAGGED), "alpha\ngamma\n");
        // The later `b` overrides the earlier `!b`.
        assert_eq!(
            include_output("tags=!b;a;b", TAGGED),
            "alpha\nbeta\ngamma\n"
        );

        // A repeated name keeps its first position: `b` is still the first
        // entry after `!**` is removed, and it is now an inclusion, so no
        // wildcard default applies and `a`'s lines are dropped.
        assert_eq!(include_output("tags=!b;!**;b", TAGGED), "beta\n");
        // Whereas a leading exclusion selects every other region.
        assert_eq!(include_output("tags=!b;!**", TAGGED), "alpha\ngamma\n");
    }

    #[test]
    fn tags_ignore_directives_for_unselected_tags() {
        use super::{TagFilterDiagnostic, select_by_tags};

        // Prose that mentions another tag drops only its own line
        // (asciidoc-rs/asciidoc-parser#1826).
        let prose = "// tag::want[]\nsee tag::other[] for details\nwanted\n// end::want[]\n\nno";
        let (output, diagnostics) = select_by_tags(prose, "want");
        assert_eq!(output, "wanted\n");
        assert!(diagnostics.is_empty());

        // Nor does a region that overlaps the selected one, or an end
        // directive with no region, have any effect.
        let overlap = "// end::c[]\n// tag::a[]\n1\n// tag::b[]\n2\n// end::a[]\n3\n// end::b[]";
        let (output, diagnostics) = select_by_tags(overlap, "a");
        assert_eq!(output, "1\n2\n");
        assert!(diagnostics.is_empty());

        let (output, diagnostics) = select_by_tags(overlap, "!a");
        assert_eq!(output, "3\n");
        assert!(diagnostics.is_empty());

        // A wildcard tracks every region, but only an end directive for a tag
        // that the include names is reported as mismatched. `b` was opened
        // inside `a`, so it is still in effect after the end of `a`.
        let (output, diagnostics) = select_by_tags(overlap, "*");
        assert_eq!(output, "1\n2\n3\n");
        assert!(matches!(
            diagnostics.as_slice(),
            [TagFilterDiagnostic::Unclosed(name)] if name == "a"
        ));
    }

    /// Selecting by many tag names takes roughly linear time. Each name used to
    /// be deduplicated, looked up for each `tag::` directive, and checked
    /// against the tags seen with a linear scan, so 100,000 names took about
    /// 6 s (issue #1465).
    #[test]
    fn tags_with_many_names_select_in_roughly_linear_time() {
        use std::time::Instant;

        use crate::tests::linear_time::assert_roughly_linear;

        assert_roughly_linear("many tag names", 5_000, |n| {
            // Request every region, plus as many names that never appear.
            let spec = (0..2 * n)
                .map(|i| format!("t{i}"))
                .collect::<Vec<_>>()
                .join(";");
            let text: String = (0..n)
                .map(|i| format!("// tag::t{i}[]\nline {i}\n// end::t{i}[]\n"))
                .collect();

            let start = Instant::now();
            let (output, diagnostics) = super::select_by_tags(&text, &spec);
            let time = start.elapsed();

            assert_eq!(output.lines().count(), n);
            // Only the unrequested half is reported, all in one diagnostic.
            assert!(matches!(
                diagnostics.as_slice(),
                [super::TagFilterDiagnostic::NotFound(missing)] if missing.len() == n
            ));

            time
        });
    }

    #[test]
    fn indent_zero_strips_block_indent() {
        let content = "    def names\n      @name.split ' '\n    end";
        assert_eq!(
            include_output("indent=0", content),
            "def names\n  @name.split ' '\nend\n"
        );
    }

    #[test]
    fn indent_positive_reindents_block() {
        let content = "    def names\n      @name.split ' '\n    end";
        assert_eq!(
            include_output("indent=2", content),
            "  def names\n    @name.split ' '\n  end\n"
        );
    }

    #[test]
    fn indent_is_added_to_flush_left_lines() {
        // A line with no indentation makes the common indent zero, so there is
        // nothing to strip, but a positive `indent` still indents every
        // non-empty line, as in Asciidoctor.
        let content = "def names\n  @name.split ' '\n\nend";
        assert_eq!(
            include_output("indent=4", content),
            "    def names\n      @name.split ' '\n\n    end\n"
        );
        assert_eq!(include_output("indent=0", content), format!("{content}\n"));
    }

    #[test]
    fn trim_trailing_whitespace_per_line_borrows_when_nothing_to_trim() {
        for source in ["", "a", "a\nb\n", "a\r\nb\r\n", "  a\n\n\tb"] {
            assert!(matches!(
                trim_trailing_whitespace_per_line(source),
                Cow::Borrowed(s) if s == source
            ));
        }
    }

    #[test]
    fn trim_trailing_whitespace_per_line_trims_each_line() {
        let trim = |source| trim_trailing_whitespace_per_line(source).into_owned();

        assert_eq!(trim("a  \nb\t\nc"), "a\nb\nc");
        assert_eq!(trim("a \t\x0B\x0C\0"), "a");

        // A line holding only whitespace becomes empty; leading whitespace is
        // kept.
        assert_eq!(trim("a\n \t\n  b \n"), "a\n\n  b\n");

        // The line ending is kept, CRLF included, and any carriage return in
        // front of it is trimmed along with the rest of the whitespace.
        assert_eq!(trim("a \r\nb\r\r\nc\r\n"), "a\r\nb\r\nc\r\n");
    }

    #[test]
    fn indent_counts_tabs_toward_block_indent() {
        // Without `tabsize`, a leading tab is part of the block indent, as
        // Asciidoctor measures it with Ruby's `lstrip`.
        let content = "\ta()\n\tif b {\n\t\tc()\n\t}";
        assert_eq!(
            include_output("indent=0", content),
            "a()\nif b {\n\tc()\n}\n"
        );
        assert_eq!(
            include_output("indent=4", content),
            "    a()\n    if b {\n    \tc()\n    }\n"
        );
    }

    #[test]
    fn leveloffset_wraps_included_content() {
        // The included content is surrounded by `:leveloffset:` attribute
        // entries that apply and then reset the offset.
        assert_eq!(
            include_output("leveloffset=+1", "== Chapter\n\nBody."),
            ":leveloffset: +1\n\n== Chapter\n\nBody.\n\n:leveloffset!:\n"
        );
    }

    #[test]
    fn uri_include_falls_back_to_link_without_allow_uri_read() {
        // A URI target is not fetched unless `allow-uri-read` is set; below
        // secure safe mode it falls back to a `link:` macro (the same rewrite
        // applied at `SafeMode::Secure`), with no warning.
        let source = "include::https://example.org/frag.adoc[]";
        let handler =
            InlineFileHandler::from_pairs([("https://example.org/frag.adoc", "SHOULD NOT APPEAR")]);
        let parser = Parser::default()
            .with_safe_mode(SafeMode::Server)
            .with_primary_file_name("main.adoc")
            .with_include_file_handler(handler);

        let (output, _source_map, warnings, _includes) = preprocess(source, &parser);

        assert_eq!(output, "link:https://example.org/frag.adoc[role=include]\n");
        assert!(warnings.is_empty(), "unexpected warnings: {warnings:?}");
    }

    #[test]
    fn uri_include_with_space_falls_back_to_passthrough_link() {
        // A remote target containing a space is wrapped in `pass:c[…]` so the
        // link macro parses correctly (matching Asciidoctor).
        let source = "include::https://example.org/no such file.adoc[]";
        let parser = Parser::default()
            .with_safe_mode(SafeMode::Server)
            .with_primary_file_name("main.adoc");

        let (output, _source_map, warnings, _includes) = preprocess(source, &parser);

        assert_eq!(
            output,
            "link:pass:c[https://example.org/no such file.adoc][role=include]\n"
        );
        assert!(warnings.is_empty(), "unexpected warnings: {warnings:?}");
    }

    #[test]
    fn uri_include_resolved_with_allow_uri_read() {
        // With `allow-uri-read` set (and safe mode below secure), the handler
        // is consulted for the URI target.
        let source = "include::https://example.org/frag.adoc[]";
        let handler =
            InlineFileHandler::from_pairs([("https://example.org/frag.adoc", "Remote content.")]);
        let parser = Parser::default()
            .with_safe_mode(SafeMode::Server)
            .with_intrinsic_attribute("allow-uri-read", "", ModificationContext::Anywhere)
            .with_primary_file_name("main.adoc")
            .with_include_file_handler(handler);

        let (output, _source_map, warnings, _includes) = preprocess(source, &parser);

        assert_eq!(output, "Remote content.\n");
        assert!(warnings.is_empty());
    }

    #[test]
    fn target_with_an_unknown_scheme_falls_back_to_link() {
        // Asciidoctor takes any target that begins with a scheme for a URI,
        // such as an Antora resource ID, even with `opts=optional`.
        for (directive, expected) in [
            (
                "include::verbatim:example$source.adoc[]",
                "link:verbatim:example$source.adoc[role=include]\n",
            ),
            (
                "include::verbatim:a b.adoc[]",
                "link:pass:c[verbatim:a b.adoc][role=include]\n",
            ),
            (
                "include::verbatim:x.adoc[opts=optional]",
                "link:verbatim:x.adoc[role=include]\n",
            ),
        ] {
            let parser = Parser::default()
                .with_safe_mode(SafeMode::Server)
                .with_primary_file_name("main.adoc");

            let (output, _source_map, warnings, _includes) = preprocess(directive, &parser);

            assert_eq!(output, expected);
            assert!(warnings.is_empty(), "unexpected warnings: {warnings:?}");
        }
    }

    #[test]
    fn target_with_an_unknown_scheme_is_first_offered_to_the_handler() {
        let handler = InlineFileHandler::from_pairs([("partial:intro.adoc", "Intro.")]);
        let parser = Parser::default()
            .with_safe_mode(SafeMode::Server)
            .with_primary_file_name("main.adoc")
            .with_include_file_handler(handler);

        let (output, _source_map, warnings, _includes) =
            preprocess("include::partial:intro.adoc[]", &parser);

        assert_eq!(output, "Intro.\n");
        assert!(warnings.is_empty(), "unexpected warnings: {warnings:?}");
    }

    #[test]
    fn target_that_is_not_a_link_is_unresolved() {
        // A Windows drive letter is not a scheme, and `allow-uri-read` means
        // that the target was tried and not found.
        for (target, allow_uri_read) in [("c:/x.adoc", false), ("partial:x.adoc", true)] {
            let mut parser = Parser::default()
                .with_safe_mode(SafeMode::Server)
                .with_primary_file_name("main.adoc");

            if allow_uri_read {
                parser = parser.with_intrinsic_attribute(
                    "allow-uri-read",
                    "",
                    ModificationContext::Anywhere,
                );
            }

            let (output, _source_map, warnings, _includes) =
                preprocess(&format!("include::{target}[]"), &parser);

            assert_eq!(
                output,
                format!("Unresolved directive in main.adoc - include::{target}[]\n")
            );
            assert_eq!(
                warnings[0].warning,
                WarningKind::IncludeFileNotFound {
                    target: target.to_owned()
                }
            );
        }
    }

    #[test]
    fn encoding_utf8_produces_no_warning() {
        // A UTF-8 `encoding` (in any accepted spelling) is honored silently.
        for encoding in ["utf-8", "UTF-8", "utf8", "UTF8"] {
            let output = include_output(&format!("encoding={encoding}"), "Content.");
            assert_eq!(output, "Content.\n");
        }

        let source = "include::sample.adoc[encoding=utf-8]";
        let handler = InlineFileHandler::from_pairs([("sample.adoc", "Content.")]);
        let parser = Parser::default()
            .with_safe_mode(SafeMode::Server)
            .with_primary_file_name("main.adoc")
            .with_include_file_handler(handler);
        let (_output, _source_map, warnings, _includes) = preprocess(source, &parser);
        assert!(warnings.is_empty(), "unexpected warnings: {warnings:?}");
    }

    #[test]
    fn non_utf8_encoding_warns_but_still_includes() {
        // A non-UTF-8 `encoding` cannot be honored, so a warning is recorded;
        // the content (as provided by the handler) is still merged.
        let source = "include::sample.adoc[encoding=iso-8859-1]";
        let handler = InlineFileHandler::from_pairs([("sample.adoc", "Résumé.")]);
        let parser = Parser::default()
            .with_safe_mode(SafeMode::Server)
            .with_primary_file_name("main.adoc")
            .with_include_file_handler(handler);

        let (output, _source_map, warnings, _includes) = preprocess(source, &parser);

        assert_eq!(output, "Résumé.\n");
        assert_eq!(warnings.len(), 1);
        assert_eq!(
            warnings[0].warning,
            WarningKind::NonUtf8IncludeEncoding {
                encoding: "iso-8859-1".to_owned()
            }
        );

        // The warning points at the first line of the included content.
        assert_eq!(
            &output[warnings[0].offset..warnings[0].offset + warnings[0].len],
            "Résumé."
        );
    }

    #[test]
    fn transcoded_include_suppresses_encoding_warning() {
        // A handler that transcodes non-UTF-8 content to UTF-8 itself returns
        // `IncludeContent::transcoded`, which honors the requested `encoding`
        // and suppresses the `NonUtf8IncludeEncoding` warning. See
        // https://github.com/asciidoc-rs/asciidoc-parser/issues/611.
        #[derive(Debug)]
        struct TranscodingFileHandler;

        impl IncludeFileHandler for TranscodingFileHandler {
            fn resolve_target(&self, _context: &IncludeContext<'_>) -> IncludeResolution {
                // Pretend the bytes on disk were `iso-8859-1` and we decoded
                // them; the returned content is valid UTF-8.
                IncludeResolution::Found(IncludeContent::transcoded("Résumé."))
            }
        }

        let source = "include::sample.adoc[encoding=iso-8859-1]";
        let parser = Parser::default()
            .with_safe_mode(SafeMode::Server)
            .with_primary_file_name("main.adoc")
            .with_include_file_handler(TranscodingFileHandler);

        let (output, _source_map, warnings, _includes) = preprocess(source, &parser);

        assert_eq!(output, "Résumé.\n");
        assert!(warnings.is_empty(), "unexpected warnings: {warnings:?}");
    }

    #[test]
    fn leveloffset_restores_previous_offset() {
        // When a `:leveloffset:` is already in effect, the include restores it
        // to that value (rather than unsetting it) afterward.
        let source = ":leveloffset: 1\n\ninclude::sample.adoc[leveloffset=+1]";
        let handler = InlineFileHandler::from_pairs([("sample.adoc", "== Chapter")]);
        let parser = Parser::default()
            .with_safe_mode(SafeMode::Server)
            .with_primary_file_name("main.adoc")
            .with_include_file_handler(handler);

        let (output, _source_map, _warnings, _includes) = preprocess(source, &parser);

        assert_eq!(
            output,
            ":leveloffset: 1\n\n:leveloffset: +1\n\n== Chapter\n\n:leveloffset: 1\n"
        );
    }

    #[test]
    fn leveloffset_restore_ignores_offset_set_within_include() {
        // A `:leveloffset:` set inside the included file must not affect the
        // value restored after the include: the restore reflects the
        // offset in effect *before* the include (here, unset).
        let source = "include::sample.adoc[leveloffset=+1]";
        let handler =
            InlineFileHandler::from_pairs([("sample.adoc", ":leveloffset: 2\n\n== Chapter")]);
        let parser = Parser::default()
            .with_safe_mode(SafeMode::Server)
            .with_primary_file_name("main.adoc")
            .with_include_file_handler(handler);

        let (output, _source_map, _warnings, _includes) = preprocess(source, &parser);

        assert_eq!(
            output,
            ":leveloffset: +1\n\n:leveloffset: 2\n\n== Chapter\n\n:leveloffset!:\n"
        );
    }

    #[test]
    fn tag_filtering_edge_cases() {
        // A lone `!` entry (no tag name) is ignored.
        assert_eq!(
            include_output("tags=foo;!", "// tag::foo[]\nx\n// end::foo[]"),
            "x\n"
        );

        // A repeated tag name updates the existing entry (last one wins).
        assert_eq!(
            include_output("tags=!foo;foo", "// tag::foo[]\nx\n// end::foo[]"),
            "x\n"
        );

        // `**` combined with `*` keeps every non-directive line.
        assert_eq!(
            include_output("tags=**;*", "// tag::a[]\nx\n// end::a[]\ny"),
            "x\ny\n"
        );

        // A negated double wildcard combined with an exclusion selects no
        // lines.
        assert_eq!(
            include_output(
                "tags=!**;!foo",
                "before\n// tag::foo[]\nf\n// end::foo[]\nafter"
            ),
            ""
        );

        // A tag directive inside a circumfix comment (followed by a space) is
        // recognized and discarded.
        assert_eq!(
            include_output("tag=x", "<!-- tag::x[] -->\nc\n<!-- end::x[] -->"),
            "c\n"
        );

        // A `tag::` that is not immediately followed by a space or end of line
        // is not a directive, so the line is kept as content.
        assert_eq!(
            include_output("tag=x", "// tag::x[]\ntag::x[]y\n// end::x[]"),
            "tag::x[]y\n"
        );
    }

    #[test]
    fn indent_edge_cases() {
        // A negative `indent` disables normalization; the content is unchanged.
        assert_eq!(
            include_output("indent=-1", "    a\n    b"),
            "    a\n    b\n"
        );

        // Empty content with `indent` is handled without panicking.
        assert_eq!(include_output("indent=0", ""), "");

        // Content that is only blank lines with `indent` is left unchanged.
        assert_eq!(include_output("indent=0", "\n\n"), "\n\n");

        // A blank line interspersed with indented lines is left untouched while
        // the indented lines are re-indented.
        assert_eq!(include_output("indent=2", "    a\n\n    b"), "  a\n\n  b\n");
    }

    #[test]
    fn indent_with_tabsize_and_untabbed_line() {
        // With `tabsize` set, leading tabs are expanded even on a block that
        // also contains a line with no tabs (which is passed through
        // unchanged).
        let source = "----\ninclude::code.rb[indent=0]\n----";
        let handler = InlineFileHandler::from_pairs([("code.rb", "\ta\nno-tab\n\tb")]);
        let parser = Parser::default()
            .with_safe_mode(SafeMode::Server)
            .with_intrinsic_attribute("tabsize", "4", ModificationContext::Anywhere)
            .with_primary_file_name("main.adoc")
            .with_include_file_handler(handler);

        let (output, _source_map, _warnings, _includes) = preprocess(source, &parser);

        // Tabs expand to the tab stop; the common indent is zero (the middle
        // line is flush left), so no further indentation change is
        // made.
        assert_eq!(output, "----\n    a\nno-tab\n    b\n----\n");
    }

    /// Preprocess `source` with `a.adoc` resolving to `content`, returning the
    /// output and the warnings raised.
    fn preprocess_with_a(source: &str, content: &'static str) -> (String, Vec<WarningKind>) {
        let handler = InlineFileHandler::from_pairs([("a.adoc", content)]);
        let parser = Parser::default()
            .with_safe_mode(SafeMode::Server)
            .with_primary_file_name("main.adoc")
            .with_include_file_handler(handler);

        let (output, _source_map, warnings, _includes) = preprocess(source, &parser);
        (output, warnings.into_iter().map(|w| w.warning).collect())
    }

    #[test]
    fn huge_indent_is_clamped() {
        // Without a cap, every indented line would allocate 2^62 spaces and
        // abort the process on the failed allocation.
        let (output, warnings) =
            preprocess_with_a("include::a.adoc[indent=4611686018427387904]", "  x\n  y");

        let padding = " ".repeat(MAX_INDENT_WIDTH);
        assert_eq!(output, format!("{padding}x\n{padding}y\n"));

        assert_eq!(
            warnings,
            vec![WarningKind::IndentWidthClamped {
                attribute: "indent".to_string(),
                maximum: MAX_INDENT_WIDTH
            }]
        );
    }

    #[test]
    fn indent_beyond_i64_is_clamped_not_zeroed() {
        // A width too large even for `i64` saturates and is clamped like any
        // other oversized width, rather than being read as `indent=0`.
        let (output, warnings) =
            preprocess_with_a("include::a.adoc[indent=99999999999999999999999]", "  x");

        assert_eq!(output, format!("{}x\n", " ".repeat(MAX_INDENT_WIDTH)));

        assert_eq!(
            warnings,
            vec![WarningKind::IndentWidthClamped {
                attribute: "indent".to_string(),
                maximum: MAX_INDENT_WIDTH
            }]
        );

        // Hugely negative still disables normalization, silently.
        let (output, warnings) =
            preprocess_with_a("include::a.adoc[indent=-99999999999999999999999]", "  x");

        assert_eq!(output, "  x\n");
        assert!(warnings.is_empty());
    }

    #[test]
    fn non_numeric_indent_is_zero() {
        // Like Ruby's `String#to_i`, a non-numeric width reads as 0.
        let (output, warnings) = preprocess_with_a("include::a.adoc[indent=abc]", "  x");

        assert_eq!(output, "x\n");
        assert!(warnings.is_empty());
    }

    #[test]
    fn indent_at_maximum_is_not_clamped() {
        let (output, warnings) = preprocess_with_a("include::a.adoc[indent=256]", "  x");

        assert_eq!(output, format!("{}x\n", " ".repeat(256)));
        assert!(warnings.is_empty());
    }

    #[test]
    fn huge_indent_on_flush_left_content_still_warns() {
        // A flush-left line has no block indent to strip, but the (clamped)
        // indent is still added to it, and the clamp warning is raised
        // because the attribute asked for an unsupported width.
        let (output, warnings) =
            preprocess_with_a("include::a.adoc[indent=4611686018427387904]", "x");

        assert_eq!(output, format!("{}x\n", " ".repeat(MAX_INDENT_WIDTH)));

        assert_eq!(
            warnings,
            vec![WarningKind::IndentWidthClamped {
                attribute: "indent".to_string(),
                maximum: MAX_INDENT_WIDTH
            }]
        );
    }

    #[test]
    fn huge_tabsize_is_clamped() {
        // Without a cap, each tab would expand to 2^62 spaces and abort the
        // process on the failed allocation.
        let (output, warnings) = preprocess_with_a(
            ":tabsize: 4611686018427387904\ninclude::a.adoc[]",
            "a\tb\n\tc",
        );

        let padding = " ".repeat(MAX_INDENT_WIDTH);

        assert_eq!(
            output,
            format!(
                ":tabsize: 4611686018427387904\na{}b\n{padding}c\n",
                " ".repeat(MAX_INDENT_WIDTH - 1)
            )
        );

        assert_eq!(
            warnings,
            vec![WarningKind::IndentWidthClamped {
                attribute: "tabsize".to_string(),
                maximum: MAX_INDENT_WIDTH
            }]
        );
    }

    #[test]
    fn huge_tabsize_without_tabs_does_not_warn() {
        // No tab is expanded, so the oversized width is never used.
        let (output, warnings) =
            preprocess_with_a(":tabsize: 4611686018427387904\ninclude::a.adoc[]", "a b");

        assert_eq!(output, ":tabsize: 4611686018427387904\na b\n");
        assert!(warnings.is_empty());
    }

    #[test]
    fn huge_tabsize_and_indent_both_warn() {
        let (output, warnings) = preprocess_with_a(
            ":tabsize: 4611686018427387904\ninclude::a.adoc[indent=4611686018427387904]",
            "\tx",
        );

        assert_eq!(
            output,
            format!(
                ":tabsize: 4611686018427387904\n{}x\n",
                " ".repeat(MAX_INDENT_WIDTH)
            )
        );

        assert_eq!(
            warnings,
            vec![
                WarningKind::IndentWidthClamped {
                    attribute: "tabsize".to_string(),
                    maximum: MAX_INDENT_WIDTH
                },
                WarningKind::IndentWidthClamped {
                    attribute: "indent".to_string(),
                    maximum: MAX_INDENT_WIDTH
                },
            ]
        );
    }

    #[test]
    fn huge_indent_warning_reaches_document() {
        let handler = InlineFileHandler::from_pairs([("a.adoc", "  x")]);
        let doc = Parser::default()
            .with_safe_mode(SafeMode::Server)
            .with_primary_file_name("main.adoc")
            .with_include_file_handler(handler)
            .parse("....\ninclude::a.adoc[indent=4611686018427387904]\n....");

        let warnings: Vec<_> = doc.warnings().map(|w| w.kind.clone()).collect();

        assert_eq!(
            warnings,
            vec![WarningKind::IndentWidthClamped {
                attribute: "indent".to_string(),
                maximum: MAX_INDENT_WIDTH
            }]
        );
    }

    #[test]
    fn cyclic_include_is_refused_as_recursive() {
        // A file that includes itself would recurse until the default
        // `max-include-depth` of 64 stopped it. The second, identical include
        // along the include path is refused instead: it is left verbatim, with
        // a "recursive include" warning.
        let handler = InlineFileHandler::from_pairs([("loop.adoc", "include::loop.adoc[]")]);

        let parser = Parser::default()
            .with_safe_mode(SafeMode::Server)
            .with_include_file_handler(handler);

        let (output, _source_map, warnings, _includes) =
            preprocess("include::loop.adoc[]", &parser);

        // The first include expands to `loop.adoc`, whose only line is the
        // refused directive.
        assert_eq!(output, "include::loop.adoc[]\n");

        assert_eq!(warnings.len(), 1);
        assert_eq!(
            warnings[0].warning,
            WarningKind::RecursiveInclude {
                target: "loop.adoc".to_owned()
            }
        );
    }

    #[test]
    fn max_include_depth_set_with_no_value_disables_includes() {
        // `max-include-depth` set as a boolean (no value) coerces like an
        // empty string in Ruby (`''.to_i == 0`), so it disables the include
        // directive just as an explicit 0 does: the directive is left
        // verbatim, silently, and the handler is never consulted.
        let handler = InlineFileHandler::from_pairs([("shared.adoc", "shared content")]);

        let parser = Parser::default()
            .with_safe_mode(SafeMode::Server)
            .with_intrinsic_attribute_bool("max-include-depth", true, ModificationContext::ApiOnly)
            .with_include_file_handler(handler);

        let (output, _source_map, warnings, _includes) =
            preprocess("include::shared.adoc[]", &parser);

        assert_eq!(output, "include::shared.adoc[]\n");
        assert!(warnings.is_empty());
    }

    #[test]
    fn max_include_depth_unset_falls_back_to_default() {
        // With `max-include-depth` explicitly unset via the API, the
        // preprocessor falls back to Asciidoctor's default of 64, so an
        // ordinary include still expands.
        let handler = InlineFileHandler::from_pairs([("shared.adoc", "shared content")]);

        let parser = Parser::default()
            .with_safe_mode(SafeMode::Server)
            .with_intrinsic_attribute_bool("max-include-depth", false, ModificationContext::ApiOnly)
            .with_include_file_handler(handler);

        let (output, _source_map, warnings, _includes) =
            preprocess("include::shared.adoc[]", &parser);

        assert_eq!(output, "shared content\n");
        assert!(warnings.is_empty());
    }

    #[test]
    fn depth_request_exceeding_max_include_depth_is_clamped() {
        // A `depth` request larger than the absolute `max-include-depth` limit
        // is clamped to it: with a limit of 2, `depth=10` still refuses the
        // third nesting level, and the diagnostic reports the clamped limit
        // (2), not the requested relative depth (10) — matching Asciidoctor.
        let handler = InlineFileHandler::from_pairs([
            ("a.adoc", "include::b.adoc[]"),
            ("b.adoc", "include::c.adoc[]"),
            ("c.adoc", "content of c"),
        ]);

        let parser = Parser::default()
            .with_safe_mode(SafeMode::Server)
            .with_intrinsic_attribute("max-include-depth", "2", ModificationContext::ApiOnly)
            .with_include_file_handler(handler);

        let (output, _source_map, warnings, _includes) =
            preprocess("include::a.adoc[depth=10]", &parser);

        assert_eq!(output, "include::c.adoc[]\n");
        assert_eq!(warnings.len(), 1);
        assert_eq!(
            warnings[0].warning,
            WarningKind::MaxIncludeDepthExceeded { limit: 2 }
        );
    }

    #[test]
    fn huge_max_include_depth_acts_as_large_limit() {
        // A positive `max-include-depth` too large to represent exactly —
        // whether beyond `usize` on a 32-bit target or beyond `i64` entirely —
        // is a very large limit, not the 0 = disabled sentinel: an ordinary
        // include still expands. (Ruby's integers are unbounded, so
        // Asciidoctor honors any such value.)
        for value in ["9223372036854775807", "9223372036854775808"] {
            let handler = InlineFileHandler::from_pairs([("shared.adoc", "shared content")]);

            let parser = Parser::default()
                .with_safe_mode(SafeMode::Server)
                .with_intrinsic_attribute("max-include-depth", value, ModificationContext::ApiOnly)
                .with_include_file_handler(handler);

            let (output, _source_map, warnings, _includes) =
                preprocess("include::shared.adoc[]", &parser);

            assert_eq!(output, "shared content\n");
            assert!(warnings.is_empty());
        }
    }

    #[test]
    fn huge_depth_request_is_clamped_not_wrapped() {
        // A huge positive `depth` request — again, whether beyond `usize` on a
        // 32-bit target or beyond `i64` entirely — is treated like any other
        // greater-than-the-limit request, clamped to the absolute
        // `max-include-depth`, rather than wrapping or collapsing into a small
        // (or zero) value that would restrict nesting further than asked.
        for value in ["9223372036854775807", "9223372036854775808"] {
            let handler = InlineFileHandler::from_pairs([
                ("a.adoc", "include::b.adoc[]"),
                ("b.adoc", "content of b"),
            ]);

            let parser = Parser::default()
                .with_safe_mode(SafeMode::Server)
                .with_intrinsic_attribute("max-include-depth", "1", ModificationContext::ApiOnly)
                .with_include_file_handler(handler);

            let (output, _source_map, warnings, _includes) =
                preprocess(&format!("include::a.adoc[depth={value}]"), &parser);

            assert_eq!(output, "include::b.adoc[]\n");
            assert_eq!(warnings.len(), 1);
            assert_eq!(
                warnings[0].warning,
                WarningKind::MaxIncludeDepthExceeded { limit: 1 }
            );
        }
    }

    #[test]
    fn ruby_to_i_skips_an_underscore_between_digits() {
        use super::ruby_to_i;

        // Every value is what Ruby's `to_i` returns.
        for (s, expected) in [
            ("1_0", 10),
            ("0_3", 3),
            ("-1_0", -10),
            ("+1_0", 10),
            ("1_2_3", 123),
            ("1_0x", 10),
            // Any other underscore ends the number.
            ("1__0", 1),
            ("_1", 0),
            ("1_", 1),
            ("-_1", 0),
            ("1_a", 1),
        ] {
            assert_eq!(ruby_to_i(s), expected, "{s}");
        }
    }

    #[test]
    fn ruby_to_f_skips_an_underscore_between_digits() {
        use super::ruby_to_f;

        // Every value is what Ruby's `to_f` returns.
        for (s, expected) in [
            ("1_0.5", 10.5),
            ("1.5_5", 1.55),
            ("-1_0.2_5x", -10.25),
            // Any other underscore ends the number.
            ("1._5", 1.0),
            ("1_.5", 1.0),
            ("1__0.5", 1.0),
            ("_1.5", 0.0),
            ("1.5_", 1.5),
        ] {
            assert_eq!(ruby_to_f(s), expected, "{s}");
        }
    }

    #[test]
    fn ifeval_reads_an_underscore_between_digits() {
        let doc = Parser::default().parse(
            ":x: 1_0\n\nifeval::[{x} == 10]\nequal to 10\nendif::[]\n\nifeval::[{x} == 1]\nequal to 1\nendif::[]",
        );
        assert_eq!(rendered_paragraphs(&doc), ["equal to 10"]);
    }

    #[test]
    fn ruby_to_i_saturates_on_overflow() {
        use super::ruby_to_i;

        assert_eq!(ruby_to_i("42"), 42);
        assert_eq!(ruby_to_i("42abc"), 42);

        // Beyond `i64` in either direction saturates by sign (Ruby's unbounded
        // integers keep the value's magnitude; 0 would invert its meaning).
        assert_eq!(ruby_to_i("9223372036854775808"), i64::MAX);
        assert_eq!(ruby_to_i("-9223372036854775809"), i64::MIN);

        // No numeric portion at all still yields 0, as Ruby's `to_i` does.
        assert_eq!(ruby_to_i("abc"), 0);
        assert_eq!(ruby_to_i("-"), 0);
        assert_eq!(ruby_to_i(""), 0);
    }

    mod include_registry {
        use super::super::{include_catalog_key, is_full_include};
        use crate::{
            Span,
            attributes::{Attrlist, AttrlistContext},
            tests::prelude::*,
        };

        #[test]
        fn catalog_key_strips_the_asciidoc_extension() {
            assert_eq!(include_catalog_key("other-chapters.adoc"), "other-chapters");
            assert_eq!(include_catalog_key("part1/tigers.adoc"), "part1/tigers");
            assert_eq!(include_catalog_key("../section-a.adoc"), "../section-a");
            assert_eq!(include_catalog_key("notes.txt"), "notes");

            // Only the trailing extension is removed, so a period elsewhere in
            // the name is kept.
            assert_eq!(
                include_catalog_key("using-.net-web-services.adoc"),
                "using-.net-web-services"
            );

            // Defensive fallback: production only reaches this function for a
            // target `is_asciidoc_file` accepted (a dotted name with a
            // non-empty stem), but a target without one is returned whole
            // rather than truncated.
            assert_eq!(include_catalog_key("no-extension"), "no-extension");
            assert_eq!(include_catalog_key(".adoc"), ".adoc");
        }

        fn is_full(attrlist_text: &str) -> bool {
            let parser = Parser::default();
            let span = Span::new(attrlist_text);
            let attrlist = Attrlist::parse(span, &parser, AttrlistContext::Inline)
                .item
                .item;
            is_full_include(&attrlist)
        }

        #[test]
        fn an_unfiltered_include_is_full() {
            assert!(is_full(""));
        }

        #[test]
        fn a_lines_selection_is_partial() {
            assert!(!is_full("lines=1..5"));

            // An empty `lines` value selects nothing in particular, so it does
            // not make the include partial on its own.
            assert!(is_full("lines="));
        }

        #[test]
        fn a_tag_selection_is_partial_unless_it_selects_everything() {
            assert!(!is_full("tags=ch2"));
            assert!(!is_full("tag=ch2"));
            assert!(!is_full("tags=ch2;ch3"));

            // The `**` wildcard selects every line, so it is a full include.
            assert!(is_full("tags=**"));
            assert!(is_full("tag=**"));
        }

        #[test]
        fn lines_takes_precedence_over_a_whole_file_tag_selection() {
            // A `lines` selection is partial even when `tags=**` is also
            // present (`lines` wins, matching the selection the
            // preprocessor applies).
            assert!(!is_full("lines=1..2,tags=**"));
        }
    }

    mod nested_file_name_tests {
        use super::super::nested_file_name;

        // With no containing file (the primary document), the target is
        // returned as its own cleaned-up path.
        #[test]
        fn no_container_returns_the_target_unchanged() {
            assert_eq!(nested_file_name(None, "chapter.adoc"), "chapter.adoc");
            assert_eq!(
                nested_file_name(None, "parts/chapter.adoc"),
                "parts/chapter.adoc"
            );
        }

        // A relative target combines with the *directory* of the containing
        // file — the fix for #131: a target several levels deep must still
        // resolve against the directory of the file that named it, not just
        // the top-level document's directory.
        #[test]
        fn relative_target_joins_the_containers_directory() {
            assert_eq!(
                nested_file_name(Some("fixtures/outer-include.adoc"), "subdir/middle.adoc"),
                "fixtures/subdir/middle.adoc"
            );
            assert_eq!(
                nested_file_name(
                    Some("fixtures/subdir/middle-include.adoc"),
                    "inner-include.adoc"
                ),
                "fixtures/subdir/inner-include.adoc"
            );
        }

        // A containing file with no directory (a bare file name) contributes
        // no offset.
        #[test]
        fn container_without_a_directory_contributes_no_offset() {
            assert_eq!(
                nested_file_name(Some("main.adoc"), "chapter.adoc"),
                "chapter.adoc"
            );
        }

        // `.` and doubled separators are dropped, and `..` pops a preceding
        // segment — including one contributed by the container's directory,
        // so a target may climb back out of it.
        #[test]
        fn dot_and_parent_segments_are_resolved() {
            assert_eq!(
                nested_file_name(Some("parts/chapter.adoc"), "./section.adoc"),
                "parts/section.adoc"
            );
            assert_eq!(
                nested_file_name(Some("parts/chapter.adoc"), "../shared/notes.adoc"),
                "shared/notes.adoc"
            );
        }

        // A `..` with nothing to pop is kept, so the result can still climb
        // above where it started (this performs no filesystem access or
        // safe-mode jailing; a handler applies those separately).
        #[test]
        fn unpoppable_parent_segments_are_preserved() {
            assert_eq!(nested_file_name(None, "../escape.adoc"), "../escape.adoc");
            // `main.adoc` has no directory to contribute, so both `..`
            // segments have nothing to pop and are kept.
            assert_eq!(
                nested_file_name(Some("main.adoc"), "../../escape.adoc"),
                "../../escape.adoc"
            );
        }

        // An absolute target (Posix root, or a Windows drive prefix) is kept
        // as-is; the container's directory is irrelevant to it.
        #[test]
        fn absolute_target_is_kept_as_is() {
            assert_eq!(
                nested_file_name(Some("parts/chapter.adoc"), "/etc/passwd"),
                "/etc/passwd"
            );
            assert_eq!(
                nested_file_name(Some(r"parts\chapter.adoc"), r"C:\Windows\system32"),
                r"C:\Windows\system32"
            );
        }

        // A backslash-separated target or container (as a directive written
        // on Windows might use) is handled the same as a forward-slash one.
        #[test]
        fn backslash_separators_are_honored() {
            assert_eq!(
                nested_file_name(Some(r"fixtures\outer-include.adoc"), r"subdir\middle.adoc"),
                "fixtures/subdir/middle.adoc"
            );
        }

        // A URI target is kept as-is, just like any other absolute target — a
        // host-supplied `IncludeFileHandler` that fetches remote content
        // (this crate's own handlers never resolve a URI; see
        // `remote-fetch-not-planned`) does not need `container`'s directory
        // to make sense of a fully-qualified URI.
        #[test]
        fn uri_target_is_kept_as_is() {
            assert_eq!(
                nested_file_name(
                    Some("fixtures/outer-include.adoc"),
                    "https://example.com/other.adoc"
                ),
                "https://example.com/other.adoc"
            );
        }

        // A relative target joins onto the *path* of a URI container without
        // disturbing its scheme and authority. A naive separator-based join
        // would fold the `//` after the scheme as if it were a doubled path
        // separator, corrupting it to a single `/` (breaking the URI); this
        // is the regression this test guards against.
        #[test]
        fn relative_target_joins_a_uri_containers_path_without_corrupting_its_scheme() {
            assert_eq!(
                nested_file_name(
                    Some("https://example.com/fixtures/outer-include.adoc"),
                    "subdir/middle-include.adoc"
                ),
                "https://example.com/fixtures/subdir/middle-include.adoc"
            );

            // A further level nests the same way, each time relative to the
            // immediately containing file's own directory.
            assert_eq!(
                nested_file_name(
                    Some("https://example.com/fixtures/subdir/middle-include.adoc"),
                    "inner-include.adoc"
                ),
                "https://example.com/fixtures/subdir/inner-include.adoc"
            );
        }

        // A URI container with no path component (just an origin) still joins
        // correctly, and a `..` that has nothing to pop is dropped at the
        // origin root rather than climbing into the authority.
        #[test]
        fn uri_container_with_no_path_joins_at_the_origin_root() {
            assert_eq!(
                nested_file_name(Some("https://example.com"), "chapter.adoc"),
                "https://example.com/chapter.adoc"
            );
        }

        // A URI container's authority (host and port) is preserved verbatim
        // and is never mistaken for a path segment to fold `..` against.
        #[test]
        fn uri_container_with_a_port_preserves_the_authority() {
            assert_eq!(
                nested_file_name(
                    Some("http://example.com:9876/fixtures/outer-include.adoc"),
                    "subdir/middle-include.adoc"
                ),
                "http://example.com:9876/fixtures/subdir/middle-include.adoc"
            );
        }

        // A Posix-absolute container (e.g. a canonicalized primary document
        // path, as a host application might supply) keeps its leading `/` in
        // the result. Regression test: an earlier version fed the container's
        // directory through the same segment-folding loop as an ordinary
        // relative one, which treats a leading `/` as an empty (doubled
        // separator) component and drops it — silently turning
        // `/tmp/docs/doc.adoc` into a relative-looking `tmp/docs/…`.
        #[test]
        fn posix_absolute_container_keeps_its_leading_slash() {
            assert_eq!(
                nested_file_name(Some("/tmp/docs/doc.adoc"), "partials/section.adoc"),
                "/tmp/docs/partials/section.adoc"
            );

            // A container that is itself the root has no directory segments
            // to contribute, but the root is still kept.
            assert_eq!(
                nested_file_name(Some("/doc.adoc"), "chapter.adoc"),
                "/chapter.adoc"
            );
        }

        // A Windows drive-letter container keeps its drive prefix, normalized
        // to a forward slash regardless of which separator the original path
        // used.
        #[test]
        fn windows_drive_container_keeps_its_drive_prefix() {
            assert_eq!(
                nested_file_name(Some(r"C:\docs\doc.adoc"), r"partials\section.adoc"),
                "C:/docs/partials/section.adoc"
            );
            assert_eq!(
                nested_file_name(Some("d:/docs/doc.adoc"), "section.adoc"),
                "D:/docs/section.adoc"
            );
        }

        // A UNC (or Windows verbatim) container keeps its two-separator root
        // rather than having it folded away as a doubled separator.
        #[test]
        fn unc_container_keeps_its_double_separator_root() {
            assert_eq!(
                nested_file_name(Some(r"\\server\share\docs\doc.adoc"), "section.adoc"),
                "//server/share/docs/section.adoc"
            );
        }

        // A target with enough `..` segments to climb past a UNC container's
        // directory must not be able to pop the server or share components
        // themselves — those are the UNC path's authority, not ordinary
        // foldable segments. Regression test: an earlier version protected
        // only the leading `//` and left `server`/`share` in the same
        // foldable stack as everything else, so three levels of `..` here
        // (one for `docs`, two more with nothing left to pop but the
        // authority) would have popped `share` and then `server` too,
        // producing the malformed `//other.adoc` — losing the authority
        // outright rather than the harmless (if unresolved) `..` a caller can
        // still recognize and clean up further, as this fix now produces.
        #[test]
        fn unc_authority_cannot_be_climbed_past_with_parent_segments() {
            assert_eq!(
                nested_file_name(Some(r"\\server\share\docs\doc.adoc"), "../../../other.adoc"),
                "//server/share/../../other.adoc"
            );
        }

        // A UNC container with nothing below its share still keeps the full
        // authority as its root.
        #[test]
        fn unc_container_with_no_further_path_keeps_the_full_authority() {
            assert_eq!(
                nested_file_name(Some(r"\\server\share\doc.adoc"), "chapter.adoc"),
                "//server/share/chapter.adoc"
            );
        }

        // A UNC container whose authority is *incomplete* — cut off before a
        // separator ends its second (share) component, here because the
        // container is exactly the share itself with nothing beyond it —
        // still doesn't panic. `path_root`'s authority scan looks for a
        // trailing separator to end each of the two components it consumes;
        // with none left to find for the second, it takes the rest of the
        // string instead of indexing past the end.
        #[test]
        fn unc_container_with_no_trailing_separator_after_the_share_still_works() {
            assert_eq!(
                nested_file_name(Some(r"\\server\share"), "doc.adoc"),
                "//server/share/doc.adoc"
            );
        }
    }

    mod include_budget {
        #![allow(clippy::indexing_slicing)]
        #![allow(clippy::unwrap_used)]

        use std::sync::{
            Arc, Mutex,
            atomic::{AtomicUsize, Ordering},
        };

        use crate::{
            SafeMode,
            parser::{
                IncludeContent, IncludeContext, IncludeFileHandler, IncludeResolution,
                preprocessor::preprocess,
            },
            tests::{fixtures::inline_file_handler::InlineFileHandler, prelude::*},
        };

        /// Serves `body(target)` for every target and counts the calls.
        #[derive(Debug)]
        struct FanOutHandler {
            calls: Arc<AtomicUsize>,
            body: fn(&str) -> String,
        }

        impl IncludeFileHandler for FanOutHandler {
            fn resolve_target(&self, context: &IncludeContext<'_>) -> IncludeResolution {
                let target = context.target();
                self.calls.fetch_add(1, Ordering::Relaxed);
                IncludeContent::new((self.body)(target)).into()
            }
        }

        fn fan_out_parser(body: fn(&str) -> String) -> (Parser, Arc<AtomicUsize>) {
            let calls = Arc::new(AtomicUsize::new(0));

            let parser = Parser::default()
                .with_safe_mode(SafeMode::Unsafe)
                .with_include_file_handler(FanOutHandler {
                    calls: Arc::clone(&calls),
                    body,
                });

            (parser, calls)
        }

        #[test]
        fn self_include_fan_out_is_refused_as_recursive_issue_1443() {
            // Regression test for
            // https://github.com/asciidoc-rs/asciidoc-parser/issues/1443: a
            // file that includes itself twice used to expand to 2^64 copies
            // before `max-include-depth` stopped it. The repeated include is
            // now refused as soon as it recurs.
            let (mut parser, calls) =
                fan_out_parser(|_| "x\ninclude::a.adoc[]\ninclude::a.adoc[]\n".to_owned());

            let doc = parser.parse("include::a.adoc[]\n");

            assert_eq!(calls.load(Ordering::Relaxed), 1);

            let warnings: Vec<_> = doc.warnings().map(|w| w.kind.clone()).collect();

            assert_eq!(
                warnings,
                vec![
                    WarningKind::RecursiveInclude {
                        target: "a.adoc".to_owned()
                    },
                    WarningKind::RecursiveInclude {
                        target: "a.adoc".to_owned()
                    },
                ]
            );
        }

        #[test]
        fn distinct_target_fan_out_is_bounded_by_max_include_count_issue_1443() {
            // Regression test for
            // https://github.com/asciidoc-rs/asciidoc-parser/issues/1443: each
            // file includes two files with new names, so no include recurs and
            // only the default `max-include-count` of 10000 bounds the
            // expansion. (Along the way, every branch that reaches the default
            // `max-include-depth` records its own depth warning.) The budget
            // warning is recorded once, and every directive after it is left
            // in place silently.
            let (mut parser, calls) = fan_out_parser(|target| {
                let stem = target.trim_end_matches(".adoc");
                format!("x\ninclude::{stem}a.adoc[]\ninclude::{stem}b.adoc[]\n")
            });

            let doc = parser.parse("include::a.adoc[]\n");

            assert_eq!(calls.load(Ordering::Relaxed), 10000);

            let count_warnings = doc
                .warnings()
                .filter(|w| w.kind == WarningKind::MaxIncludeCountExceeded { limit: 10000 })
                .count();

            assert_eq!(count_warnings, 1);
        }

        #[test]
        fn max_include_count_is_shared_with_table_cells() {
            // An AsciiDoc table cell is preprocessed in a pass of its own, but
            // it draws on the same budget as the rest of the document.
            let handler = InlineFileHandler::from_pairs([("a.adoc", "content of a")]);

            let mut parser = Parser::default()
                .with_safe_mode(SafeMode::Server)
                .with_intrinsic_attribute("max-include-count", "1", ModificationContext::ApiOnly)
                .with_include_file_handler(handler);

            let source = "include::a.adoc[]\n\n|===\na|include::a.adoc[]\n|===\n";

            let doc = parser.parse(source);

            let warnings: Vec<_> = doc.warnings().map(|w| w.kind.clone()).collect();
            assert_eq!(
                warnings,
                vec![
                    WarningKind::MaxIncludeCountExceeded { limit: 1 },
                    // The directive is left in the cell as it is written.
                    WarningKind::UnknownBlockMacro {
                        name: "include".to_owned()
                    },
                ]
            );

            // A reused parser starts the next document with a fresh budget.
            let doc = parser.parse("include::a.adoc[]\n");
            assert_eq!(doc.warnings().count(), 0);
        }

        #[test]
        fn max_include_count_of_zero_refuses_every_include() {
            let handler = InlineFileHandler::from_pairs([("a.adoc", "content of a")]);

            let parser = Parser::default()
                .with_safe_mode(SafeMode::Server)
                .with_intrinsic_attribute_bool(
                    "max-include-count",
                    true,
                    ModificationContext::ApiOnly,
                )
                .with_include_file_handler(handler);

            let (output, _source_map, warnings, _includes) =
                preprocess("include::a.adoc[]\ninclude::a.adoc[]", &parser);

            assert_eq!(output, "include::a.adoc[]\ninclude::a.adoc[]\n");
            assert_eq!(warnings.len(), 1);
            assert_eq!(
                warnings[0].warning,
                WarningKind::MaxIncludeCountExceeded { limit: 0 }
            );
        }

        #[test]
        fn max_include_size_stops_further_includes() {
            // The second include would take the included content to 10 bytes,
            // past the limit of 9, so it is refused; the third would still
            // fit, but once the budget is exhausted nothing more is expanded.
            let handler = InlineFileHandler::from_pairs([
                ("a.adoc", "aaaaa"),
                ("b.adoc", "bbbbb"),
                ("c.adoc", "c"),
            ]);

            let parser = Parser::default()
                .with_safe_mode(SafeMode::Server)
                .with_intrinsic_attribute("max-include-size", "9", ModificationContext::ApiOnly)
                .with_include_file_handler(handler);

            let (output, _source_map, warnings, _includes) = preprocess(
                "include::a.adoc[]\ninclude::b.adoc[]\ninclude::c.adoc[]",
                &parser,
            );

            assert_eq!(output, "aaaaa\ninclude::b.adoc[]\ninclude::c.adoc[]\n");
            assert_eq!(warnings.len(), 1);
            assert_eq!(
                warnings[0].warning,
                WarningKind::MaxIncludeSizeExceeded { limit: 9 }
            );
        }

        /// Knows the size of each file, and returns
        /// [`IncludeResolution::TooLarge`] for one that is larger than
        /// `own_limit` or than what is left of the document's limit. Records
        /// what was left at each call.
        #[derive(Debug)]
        struct SizeCheckingHandler {
            own_limit: usize,
            remaining: Arc<Mutex<Vec<Option<usize>>>>,
        }

        impl IncludeFileHandler for SizeCheckingHandler {
            fn resolve_target(&self, context: &IncludeContext<'_>) -> IncludeResolution {
                let remaining = context.remaining_include_size();
                self.remaining.lock().unwrap().push(remaining);

                let size: usize = context.target().trim_end_matches(".adoc").parse().unwrap();

                if size > remaining.unwrap_or(self.own_limit) {
                    IncludeResolution::TooLarge
                } else {
                    IncludeContent::new("x".repeat(size)).into()
                }
            }
        }

        #[test]
        fn too_large_resolution_stops_further_includes_issue_1856() {
            // Each file is within the limit of 9 by itself, but the second is
            // over what the first leaves. The third would still fit, but once
            // the budget is exhausted the handler is not asked again.
            let remaining = Arc::new(Mutex::new(vec![]));

            let parser = Parser::default()
                .with_safe_mode(SafeMode::Server)
                .with_intrinsic_attribute("max-include-size", "9", ModificationContext::ApiOnly)
                .with_include_file_handler(SizeCheckingHandler {
                    own_limit: usize::MAX,
                    remaining: Arc::clone(&remaining),
                });

            let (output, _source_map, warnings, _includes) = preprocess(
                "include::5.adoc[]\ninclude::6.adoc[]\ninclude::1.adoc[]",
                &parser,
            );

            assert_eq!(output, "xxxxx\ninclude::6.adoc[]\ninclude::1.adoc[]\n");
            assert_eq!(*remaining.lock().unwrap(), vec![Some(9), Some(4)]);
            assert_eq!(warnings.len(), 1);
            assert_eq!(
                warnings[0].warning,
                WarningKind::MaxIncludeSizeExceeded { limit: 9 }
            );
        }

        #[test]
        fn too_large_resolution_without_a_limit_is_not_readable() {
            // The document has no limit to report, so only this include fails.
            let remaining = Arc::new(Mutex::new(vec![]));

            let parser = Parser::default()
                .with_safe_mode(SafeMode::Server)
                .with_intrinsic_attribute_bool(
                    "max-include-size",
                    false,
                    ModificationContext::ApiOnly,
                )
                .with_include_file_handler(SizeCheckingHandler {
                    own_limit: 5,
                    remaining: Arc::clone(&remaining),
                });

            let (output, _source_map, warnings, _includes) =
                preprocess("include::6.adoc[]\ninclude::1.adoc[]", &parser);

            assert_eq!(
                output,
                "Unresolved directive in (root file) - include::6.adoc[]\nx\n"
            );
            assert_eq!(*remaining.lock().unwrap(), vec![None, None]);
            assert_eq!(warnings.len(), 1);
            assert_eq!(
                warnings[0].warning,
                WarningKind::IncludeFileNotReadable {
                    target: "6.adoc".to_owned()
                }
            );
        }

        #[test]
        fn unset_budget_attributes_remove_the_limits() {
            let handler = InlineFileHandler::from_pairs([("a.adoc", "content of a")]);

            let parser = Parser::default()
                .with_safe_mode(SafeMode::Server)
                .with_intrinsic_attribute_bool(
                    "max-include-count",
                    false,
                    ModificationContext::ApiOnly,
                )
                .with_intrinsic_attribute_bool(
                    "max-include-size",
                    false,
                    ModificationContext::ApiOnly,
                )
                .with_include_file_handler(handler);

            let (output, _source_map, warnings, _includes) =
                preprocess("include::a.adoc[]", &parser);

            assert_eq!(output, "content of a\n");
            assert!(warnings.is_empty());
        }

        #[test]
        fn budget_attributes_cannot_be_raised_by_the_document() {
            let handler = InlineFileHandler::from_pairs([("a.adoc", "content of a")]);

            let mut parser = Parser::default()
                .with_safe_mode(SafeMode::Server)
                .with_intrinsic_attribute("max-include-count", "1", ModificationContext::ApiOnly)
                .with_include_file_handler(handler);

            let doc =
                parser.parse(":max-include-count: 5\n\ninclude::a.adoc[]\n\ninclude::a.adoc[]\n");

            assert!(
                doc.warnings()
                    .any(|w| w.kind == WarningKind::MaxIncludeCountExceeded { limit: 1 })
            );
        }

        #[test]
        fn file_may_include_a_different_region_of_itself() {
            // The attribute list is part of the recursion key, so a file can
            // include one of its own tagged regions; only a repeat of the very
            // same directive along the include path is refused.
            let handler = InlineFileHandler::from_pairs([(
                "a.adoc",
                "top\n// tag::part[]\npart\ninclude::a.adoc[tag=part]\n// end::part[]\ninclude::a.adoc[tag=part]",
            )]);

            let parser = Parser::default()
                .with_safe_mode(SafeMode::Server)
                .with_include_file_handler(handler);

            let (output, _source_map, warnings, _includes) =
                preprocess("include::a.adoc[]", &parser);

            assert_eq!(
                output,
                "top\n// tag::part[]\npart\npart\ninclude::a.adoc[tag=part]\n// end::part[]\npart\ninclude::a.adoc[tag=part]\n"
            );

            assert_eq!(warnings.len(), 2);
            assert_eq!(
                warnings[0].warning,
                WarningKind::RecursiveInclude {
                    target: "a.adoc".to_owned()
                }
            );
        }

        #[test]
        fn attribute_reference_selecting_a_new_region_is_not_recursive() {
            // The recursion key uses the attribute list after attribute
            // substitution. The included region changes `part`, so the same
            // directive written again selects a different region and is not a
            // repeat.
            let handler = InlineFileHandler::from_pairs([(
                "a.adoc",
                "// tag::first[]\n:part: second\ninclude::a.adoc[tag={part}]\n// end::first[]\n// tag::second[]\nsecond region\n// end::second[]",
            )]);

            let parser = Parser::default()
                .with_safe_mode(SafeMode::Server)
                .with_include_file_handler(handler);

            let (output, _source_map, warnings, _includes) =
                preprocess(":part: first\n\ninclude::a.adoc[tag={part}]", &parser);

            assert_eq!(output, ":part: first\n\n:part: second\nsecond region\n");
            assert!(warnings.is_empty());
        }

        #[test]
        fn non_asciidoc_self_include_is_not_refused() {
            // A non-AsciiDoc include cannot recurse, so it is never refused as
            // recursive, even when a file includes itself.
            let handler = InlineFileHandler::from_pairs([("a.txt.rb", "include::a.txt.rb[]")]);

            let parser = Parser::default()
                .with_safe_mode(SafeMode::Server)
                .with_include_file_handler(handler);

            let (output, _source_map, warnings, _includes) =
                preprocess("include::a.txt.rb[]", &parser);

            assert_eq!(output, "include::a.txt.rb[]\n");
            assert!(warnings.is_empty());
        }
    }

    /// The preprocessing pass runs before the header is parsed, yet its
    /// conditionals see the attributes that the header assigns (the title's
    /// `doctitle`, the author line's `author`, `firstname`, …, `authorcount`,
    /// the revision line's `revnumber`, …) wherever Asciidoctor's do. Every
    /// expectation here is Asciidoctor 2.0.26's output for the same source.
    mod header_attributes {
        use crate::{
            Document, Parser, SafeMode,
            blocks::{Block, FindBlocks, IsBlock},
            tests::{
                assert_dom::{assert_rendered_contains, refute_rendered_contains},
                fixtures::inline_file_handler::InlineFileHandler,
                linear_time::{assert_roughly_linear, timed_parse},
                prelude::{InterpretedValue, first_section, rendered_paragraphs},
            },
        };

        /// Summarizes `doc` as its sections (`hN:title`, `N` being the HTML
        /// heading level) and paragraphs, in document order, joined with
        /// ` | `: the summary that the Asciidoctor probes print.
        fn outline(doc: &Document) -> String {
            doc.descendant_blocks()
                .filter_map(|block| match block {
                    Block::Section(section) => Some(format!(
                        "h{}:{}",
                        section.level() + 1,
                        section.section_title()
                    )),
                    Block::Simple(_) => block.rendered_content().map(str::to_owned),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join(" | ")
        }

        #[track_caller]
        fn assert_outlines(cases: &[(&str, &str)]) {
            for (source, expected) in cases {
                let doc = Parser::default().parse(source);
                assert_eq!(outline(&doc), *expected, "source: {source:?}");
            }
        }

        /// Parses `source` as `main.adoc`, with `files` beside it.
        fn parse_with_files<const N: usize>(
            source: &str,
            files: [(&'static str, &'static str); N],
        ) -> Document {
            Parser::default()
                .with_safe_mode(SafeMode::Server)
                .with_primary_file_name("main.adoc")
                .with_include_file_handler(InlineFileHandler::from_pairs(files))
                .parse(source)
        }

        #[test]
        fn body_sees_the_finished_header() {
            assert_outlines(&[
                ("= T\nJane Doe\n\nifdef::author[has author]", "has author"),
                ("= T\n\nifdef::doctitle[has doctitle]", "has doctitle"),
                (
                    "= T\nJane Doe\n\nifeval::[{authorcount} == 1]\none\nendif::[]",
                    "one",
                ),
                (
                    "= T\n:author: Jane Doe\n\nifeval::[{authorcount} == 1]\none\nendif::[]",
                    "one",
                ),
                (
                    "= T\n:author: Jane Doe\n\nifdef::firstname[has {firstname}]",
                    "has Jane",
                ),
                (
                    "= T\nJane Doe; Ann Lee\n\nifeval::[{authorcount} == 2]\ntwo\nendif::[]\nifdef::authors[{authors}]",
                    "two\nJane Doe, Ann Lee",
                ),
                (
                    "= T\nJane Doe <jane@example.com>\n\nifdef::email[has email]",
                    "has email",
                ),
                (
                    "= T\nJane Doe\nv1.2, 2020-01-01: remark\n\nifdef::revnumber[rev {revnumber}]\nifdef::revdate[date {revdate}]\nifdef::revremark[remark {revremark}]",
                    "rev 1.2\ndate 2020-01-01\nremark remark",
                ),
                // A header that ends with a line of body text, not a blank
                // line.
                (
                    "= T\nJane Doe\nv1.0\nsome text\nifdef::author[has author]",
                    "some text\nhas author",
                ),
                // A line that starts with a colon is not a revision line.
                (
                    "= T\nJane Doe\n:remark\nifdef::revremark[has remark]\nifdef::author[a={author}]",
                    ":remark\na=Jane Doe",
                ),
                ("= T\n\nifdef::authorcount[defined]", "defined"),
                ("= T\n:x: 1\n\nifdef::doctitle[dt]", "dt"),
            ]);
        }

        #[test]
        fn body_sees_header_entries_as_the_header_resolves_them() {
            assert_outlines(&[
                (
                    "= T\n:doctitle: Other\n\nifeval::[\"{doctitle}\" == \"Other\"]\nother\nendif::[]",
                    "other",
                ),
                // An empty `doctitle` entry gives way to the title.
                (
                    "= T\n:doctitle:\n\nifeval::[\"{doctitle}\" == \"T\"]\nback-to-t\nendif::[]",
                    "back-to-t",
                ),
                // Without a title line, `title` supplies `doctitle`.
                (
                    ":title: Ti\n\npara\n\nifdef::doctitle[dt={doctitle}]",
                    "para | dt=Ti",
                ),
                // A header entry that a body entry could not make.
                (
                    "= T\n:doctype: book\n\nifeval::[\"{doctype}\" == \"book\"]\nbook\nendif::[]",
                    "book",
                ),
            ]);
        }

        #[test]
        fn header_sees_what_its_lines_have_assigned_so_far() {
            assert_outlines(&[
                // Above the author line, there is no count yet.
                (
                    "= T\nifdef::authorcount[:x: yes]\nJane Doe\n\nx={x}",
                    "x={x}",
                ),
                ("= T\n:x: 1\nifdef::authorcount[:y: yes]\n\ny={y}", "y={y}"),
                // Below it, there is.
                (
                    "= T\nJane Doe\nifeval::[{authorcount} == 1]\n:y: yes\nendif::[]\n\ny={y}",
                    "y=yes",
                ),
                (
                    "= T\nJane Doe\nifdef::firstname[:y: {firstname}]\n\ny={y}",
                    "y=Jane",
                ),
                // An `author` entry is split into names only at the end of the
                // header.
                (
                    "= T\n:author: Jane Doe\nifdef::firstname[:y: {firstname}]\n\ny={y}",
                    "y={y}",
                ),
                (
                    ":author: Ann Lee\n= T\nifdef::firstname[:a: yes]\nJane Doe\nifdef::firstname[:b: {firstname}]\n\na={a} b={b}",
                    "a={a} b=Jane",
                ),
                // The same for the revision line.
                (
                    "= T\nJane Doe\nifdef::revnumber[:a: yes]\nv1.0\nifdef::revnumber[:b: yes]\n\na={a} b={b}",
                    "a={a} b=yes",
                ),
                (
                    "= T\nJane Doe\nv1.2\nifdef::revnumber[:y: {revnumber}]\n\ny={y}",
                    "y=1.2",
                ),
                (
                    "= T\nJane Doe\nv1.0\n:x: {revnumber}\nifeval::[\"{x}\" == \"1.0\"]\n:y: yes\nendif::[]\n\ny={y}",
                    "y=yes",
                ),
            ]);
        }

        #[test]
        fn doctitle_is_assigned_after_the_line_below_the_title() {
            // Asciidoctor looks one line past the title before it takes it, so
            // a directive on that line runs before `doctitle` is assigned, and
            // one further down runs after.
            assert_outlines(&[
                ("ifdef::doctitle[:y: yes]\n= T\n\ny={y}", "y={y}"),
                ("= T\nifdef::doctitle[:y: {doctitle}]\n\ny={y}", "y={y}"),
                (
                    "= T\nifdef::doctitle[:a: yes]\n:b: {doctitle}\nifdef::doctitle[:c: yes]\n\na={a} b={b} c={c}",
                    "a={a} b=T c=yes",
                ),
                (
                    "= T\n// comment\nifdef::doctitle[:a: yes]\n\na={a}",
                    "a=yes",
                ),
                // A conditional on that line can still supply the author line,
                // but finds nothing to supply it from.
                ("= T\nifdef::doctitle[Jane Doe]\n\nifdef::author[a]", ""),
                (
                    "= T\n:x: 1\nifdef::doctitle[Jane Doe]\n\nifdef::author[a={author}]",
                    "a=Jane Doe",
                ),
            ]);
        }

        #[test]
        fn names_from_an_author_entry_arrive_after_the_first_body_line() {
            // With an author line, Asciidoctor skips the blank lines below the
            // header, which runs the directives up to the first body line,
            // before it splits an overriding `author` entry into names. Those
            // directives see the line's `firstname`, and later ones the
            // entry's.
            assert_outlines(&[
                (
                    "= T\nJane Doe\n:author: Ann Lee\n\nifeval::[\"{firstname}\" == \"Jane\"]\njane\nendif::[]\nifeval::[\"{firstname}\" == \"Ann\"]\nann\nendif::[]",
                    "jane\nann",
                ),
                // However many blank lines there are.
                (
                    "= T\nJane Doe\n:author: Ann Lee\n\n\nifeval::[\"{firstname}\" == \"Jane\"]\njane\nendif::[]\nifeval::[\"{firstname}\" == \"Ann\"]\nann\nendif::[]",
                    "jane\nann",
                ),
                (
                    "= T\nJane Doe\n:author: Ann Lee\n\npara\n\nifeval::[\"{firstname}\" == \"Jane\"]\njane\nendif::[]\nifeval::[\"{firstname}\" == \"Ann\"]\nann\nendif::[]",
                    "para | ann",
                ),
                (
                    "= T\nJane Doe\n:author: Ann Lee\n\nifeval::[\"{author}\" == \"Ann Lee\"]\nauthor-ann\nendif::[]\nifeval::[\"{firstname}\" == \"Jane\"]\nfirst-jane\nendif::[]",
                    "author-ann",
                ),
                (
                    "= T\nJane Doe\n:author: Ann Lee\n\nifeval::[\"{firstname}\" == \"Jane\"]\n:x: jane\nendif::[]\n:y: {firstname}\n\nx={x} y={y}",
                    "x=jane y=Ann",
                ),
            ]);
        }

        #[test]
        fn without_a_title_the_header_ends_below_the_first_block() {
            // Asciidoctor looks for a title in the first block and ends the
            // header only once it has read two lines of it (one, for a
            // discrete heading), so directives up to there see no count.
            assert_outlines(&[
                (
                    "ifdef::authorcount[defined]\n\nifeval::[{authorcount} == 0]\nzero\nendif::[]",
                    "",
                ),
                ("para\nifdef::authorcount[x]", "para"),
                ("para\nmore\nifdef::authorcount[x]", "para\nmore\nx"),
                ("para\n\nifdef::authorcount[defined]", "para | defined"),
                (
                    ":author: Jane Doe\n\nifeval::[{authorcount} == 1]\none\nendif::[]",
                    "",
                ),
                (
                    ":author: Jane Doe\n\npara\n\nifeval::[{authorcount} == 1]\none\nendif::[]",
                    "para | one",
                ),
                ("[discrete]\n= T\nifdef::authorcount[x]", "h1:T | x"),
                ("[discrete]\npara\nifdef::authorcount[x]", "para\nx"),
                // A style that an attribute reference gives is read as
                // resolved, as the header reads it.
                (
                    ":s: discrete\n[{s}]\n= T\nifdef::authorcount[x]",
                    "h1:T | x",
                ),
                (":s: float\n[{s}.r]\n= T\nifdef::authorcount[x]", "h1:T | x"),
                (
                    ":s: discrete\n[{s}]\npara\nifdef::authorcount[x]",
                    "para\nx",
                ),
                (
                    ".Block\n= T\nifdef::authorcount[x]\n\nifdef::authorcount[y]",
                    "h1:T | y",
                ),
            ]);
        }

        #[test]
        fn title_line_below_block_metadata_and_blank_lines_or_comments() {
            // Asciidoctor reads the block attribute line, and the blank lines
            // and comments below it, as block metadata before it looks for
            // the document title, so `= T` is the title, and the header takes
            // it too. The directive below it is evaluated before the title
            // line has assigned anything, as below any title line.
            for source in [
                "[.role]\n\n= T\nifndef::authorcount[:x: yes]\n\nx={x} count={authorcount}",
                "[.role]\n// c\n= T\nifndef::authorcount[:x: yes]\n\nx={x} count={authorcount}",
            ] {
                let doc = Parser::default().parse(source);
                assert_eq!(doc.header().title(), Some("T"), "source: {source:?}");
                assert_eq!(
                    rendered_paragraphs(&doc),
                    ["x=yes count=0"],
                    "source: {source:?}"
                );
            }
        }

        #[test]
        fn style_from_an_entry_that_this_pass_has_not_applied() {
            // This pass applies no attribute entry below a blank line and a
            // line of the body (the comment, to it), so it holds the `s` of
            // the entry above, where the header holds the one below, as
            // Asciidoctor does. The style is read with the header's value of
            // `s`: under `abstract`, `= T` is the title, so the directive
            // below it sees no `authorcount`; under `discrete`, it is a
            // discrete heading, and the directive sees the finished header.
            assert_outlines(&[
                (
                    ":s: discrete\n[.r]\n\n// c\n:s: abstract\n[{s}]\n= T\nifdef::authorcount[x]\n\nbody",
                    "body",
                ),
                (
                    ":s: abstract\n[.r]\n\n// c\n:s: discrete\n[{s}]\n= T\nifdef::authorcount[x]\n\nbody",
                    "h1:T | x | body",
                ),
            ]);

            let doc = Parser::default().parse(
                ":s: discrete\n[.r]\n\n// c\n:s: abstract\n[{s}]\n= T\nifdef::authorcount[x]\n\nbody",
            );
            assert_eq!(doc.header().title(), Some("T"));
            assert_eq!(doc.attribute_value("author"), InterpretedValue::Unset);
        }

        #[test]
        fn title_line_that_the_header_does_not_take() {
            // This pass applies no attribute entry below a blank line and a
            // line of the body (the comment, to it), so it does not hold the
            // `leveloffset` of 1 that makes `= T` a level-1 section heading,
            // and reads `= T` as the title, as it reads a section title of any
            // level. The header applies the entry, as Asciidoctor does, and
            // finds `= T` is no title. The pass follows the header: once the
            // line after `= T` is read, the header ends, as it does below the
            // first line of any document without a title and the line after
            // it, so the directive below them sees the `authorcount` that the
            // end of the header assigns.
            let doc = Parser::default().parse(
                "[.r]\n\n// c\n:leveloffset: 1\n= T\nJane Doe\nifndef::authorcount[:x: yes]\n\nx={x} count={authorcount}",
            );

            assert_eq!(doc.header().title(), None);
            assert_eq!(first_section(&doc).level(), 1);
            assert_eq!(rendered_paragraphs(&doc), ["Jane Doe", "x={x} count=0"]);
        }

        #[test]
        fn title_line_under_an_offset_that_this_pass_has_not_applied() {
            // The reverse of the test above: the header applies the entry and
            // takes `== T` as the title under `leveloffset` -1, while this
            // pass, which does not apply it, holds `== T` a level-1 heading.
            // The pass follows the header, so the author line is read, and
            // the directive below it sees `author`: what it leaves is the
            // revision line.
            for source in [
                "[.r]\n\n// c\n:leveloffset: -1\n== T\nJane Doe\nifdef::author[yes]\n\nbody",
                "\n// c\n:leveloffset: -1\n== T\nJane Doe\nifdef::author[yes]\n\nbody",
            ] {
                let doc = Parser::default().parse(source);

                assert_eq!(doc.header().title(), Some("T"), "source: {source:?}");
                assert_eq!(
                    doc.attribute_value("author"),
                    InterpretedValue::Value("Jane Doe"),
                    "source: {source:?}"
                );
                assert_eq!(
                    doc.attribute_value("revdate"),
                    InterpretedValue::Value("yes"),
                    "source: {source:?}"
                );
                assert_eq!(rendered_paragraphs(&doc), ["body"], "source: {source:?}");
            }
        }

        #[test]
        fn anchor_with_an_invalid_name_is_the_first_line_of_the_body() {
            // `[[1a]]` is not a block anchor, so it is not block metadata
            // either: it is the first line of a document without a title, and
            // `= T` the line after it. The header ends with these two, so the
            // directive below them sees the `authorcount` that its end
            // assigns.
            let doc = Parser::default()
                .parse("[[1a]]\n= T\nifndef::authorcount[:x: yes]\n\nx={x} count={authorcount}");

            assert_eq!(doc.header().title(), None);
            assert_eq!(rendered_paragraphs(&doc), ["[[1a]]\n= T", "x={x} count=0"]);
        }

        #[test]
        fn table_cell_sees_the_document_attributes_as_they_stand() {
            // A cell's first line is preprocessed on its own, with the
            // document's attributes, and reads no header.
            let doc = Parser::default()
                .parse("= T\nJane Doe\n\n|===\na|ifdef::author[cell author={author}]\n|===");
            assert_rendered_contains(&doc, "cell author=Jane Doe");

            let doc = Parser::default()
                .parse("= T\n\n:authorcount!:\n\n|===\na|ifdef::authorcount[cell count]\n|===");
            refute_rendered_contains(&doc, "cell count");
        }

        #[test]
        fn include_targets_and_included_lines_see_header_attributes() {
            let doc = parse_with_files(
                "= T\nJane Doe\n\ninclude::{firstname}.adoc[]",
                [("Jane.adoc", "from jane")],
            );
            assert_eq!(outline(&doc), "from jane");

            let doc = parse_with_files(
                "= T\nJane Doe\ninclude::{firstname}.adoc[]\n\nx={x}",
                [("Jane.adoc", ":x: jane")],
            );
            assert_eq!(outline(&doc), "x=jane");

            // An included author line is the header's author line.
            let doc = parse_with_files(
                "= T\ninclude::author.adoc[]\n\nifdef::author[a={author}]",
                [("author.adoc", "Jane Doe")],
            );
            assert_eq!(outline(&doc), "a=Jane Doe");

            // A comment block that a file that is not AsciiDoc brings into the
            // header is one comment there, blank lines included, as it is in
            // an AsciiDoc file.
            for body in ["////\n\n////", "////\na comment\n////"] {
                let doc = parse_with_files(
                    "= T\ninclude::notes.rb[]\nJane Doe\n\nifdef::author[yes]",
                    [("notes.rb", body)],
                );
                assert_eq!(outline(&doc), "yes", "notes.rb: {body:?}");
            }
        }

        #[test]
        fn level_offsets_are_restored_around_includes() {
            // The entries that set and restore `leveloffset` around an
            // include count, in the header and out of it, nested or not.
            let doc = parse_with_files(
                "= T\nJane Doe\ninclude::a.adoc[leveloffset=+1]\n\n== Top\n\ninclude::b.adoc[leveloffset=+1]\n\n== After",
                [("a.adoc", ":x: 1"), ("b.adoc", "== B")],
            );
            assert_eq!(outline(&doc), "h2:Top | h3:B | h2:After");

            let doc = parse_with_files(
                "= T\n\ninclude::outer.adoc[leveloffset=+1]",
                [
                    (
                        "outer.adoc",
                        "== Outer\n\ninclude::inner.adoc[leveloffset=+1]\n\n== Outer2",
                    ),
                    ("inner.adoc", "== Inner"),
                ],
            );
            assert_eq!(outline(&doc), "h3:Outer | h4:Inner | h3:Outer2");

            let doc = parse_with_files(
                "= T\ninclude::a.adoc[leveloffset=+1]\n\ninclude::b.adoc[leveloffset=+1]\n\n== After",
                [("a.adoc", "== A"), ("b.adoc", "== B")],
            );
            assert_eq!(outline(&doc), "h3:A | h3:B | h2:After");

            // Directly below a line of a paragraph, the entry that sets the
            // offset is a line of the paragraph, and sets nothing.
            let doc = parse_with_files(
                "= T\n\npara\ninclude::outer.adoc[leveloffset=+1]\n\n== After",
                [
                    (
                        "outer.adoc",
                        "== Outer\n\ninclude::inner.adoc[leveloffset=+1]\n\n== Outer2",
                    ),
                    ("inner.adoc", "== Inner"),
                ],
            );
            assert_eq!(
                outline(&doc),
                "para\n:leveloffset: +1 | h2:Outer | h3:Inner | h2:Outer2 | h2:After"
            );

            // Directly below the entry that restores the offset, an attribute
            // entry is one.
            let doc = parse_with_files(
                "= T\n\ninclude::a.adoc[leveloffset=+1]\n:y: 2\n\nifdef::y[has y]",
                [("a.adoc", "== A")],
            );
            assert_eq!(outline(&doc), "h3:A | has y");
        }

        /// Above the first blank line, an attribute entry is one only between
        /// blocks: in the text of a block, a line shaped like one sets nothing
        /// that a directive below it could see (issue #1774, item 9). Whether
        /// `x` is set below each of these is what Asciidoctor 2.0.26 decides.
        #[test]
        fn entry_shaped_line_in_the_first_block_is_text() {
            for (above, sets) in [
                // Paragraphs, and what may stand above or among their lines.
                ("para", false),
                ("para\npara", false),
                (" literal", false),
                ("NOTE: para", false),
                ("> quote", false),
                ("para\n// comment", false),
                ("para\n:y: 1", false),
                ("para\n.Title", false),
                ("para\n== S", false),
                ("para\n* item", false),
                ("para\nimage::a.png[]", false),
                ("para\n[not an attribute list", false),
                ("custom::macro[]", false),
                (":y: 1\npara", false),
                (".Title\npara", false),
                ("[quote]\npara", false),
                ("// comment\npara", false),
                ("////\nc\n////\npara", false),
                ("== S\npara", false),
                ("[discrete]\n== S\npara", false),
                ("image::a.png[]\npara", false),
                ("ifndef::y[para]", false),
                ("include::a.txt[]", false),
                ("= T\nJane Doe\nv1.0\npara", false),
                // List items.
                ("* item", false),
                (". item", false),
                ("<1> item", false),
                ("term:: text", false),
                ("term::\ntext", false),
                ("* item\n[.role]", false),
                ("* item\n+\npara", false),
                ("= T\nJane Doe\nv1.0\n* item", false),
                // Verbatim blocks and tables.
                ("----\ncode", false),
                ("----\n[.role]", false),
                ("```ruby\ncode", false),
                ("|===\n|cell", false),
                ("----\ncode\n----\npara", false),
                ("[source]\n--\ncode", false),
                ("[listing]\n--\ncode", false),
                ("[literal.role]\n--\ncode", false),
                ("[pass]\n--\ncode", false),
                ("[verse]\n--\ncode", false),
                ("[verse]\n____\ncode", false),
                ("para\n[source]\n--\ncode", false),
                (
                    "[source]\n.Title\n// comment\n:y: 1\n[[id]]\n[.role]\n--\ncode",
                    false,
                ),
                // Between blocks.
                ("== S", true),
                ("[discrete]\n== S", true),
                ("# S", true),
                ("image::a.png[]", true),
                ("toc::[]", true),
                ("'''", true),
                ("<<<", true),
                ("[.role]", true),
                (".Title", true),
                ("// comment", true),
                ("////\nc\n////", true),
                ("para\n////\nc\n////", true),
                ("para\n[.role]", true),
                ("para\n[[id]]", true),
                ("----\ncode\n----", true),
                ("```ruby\ncode\n```", true),
                ("|===\n|cell\n|===", true),
                ("====\npara\n====", true),
                ("[source]\n--\ncode\n--", true),
                ("[verse]\n____\ncode\n____", true),
                // Trailing spaces make no difference.
                ("----\ncode\n---- ", true),
                ("para\n[.role] ", true),
                ("para\n ", true),
                ("= T", true),
                ("= T\nJane Doe\nv1.0", true),
                ("= T\nJane Doe\nv1.0\n[.role]", true),
            ] {
                let source = format!("{above}\n:x: 1\nifdef::x[]\n\nset\nendif::[]");
                let doc = parse_with_files(&source, [("a.txt", "para")]);

                assert_eq!(outline(&doc).ends_with("set"), sets, "{source}");
            }

            // The content of an open block with a verbatim style is text, and
            // that of any other one is not.
            for (style, sets) in [
                ("[source]", false),
                ("[verse]", false),
                ("[source]\n[quote]", true),
                ("[source]\n--\ncode\n--", true),
                ("[.role]", true),
            ] {
                let source = format!("{style}\n--\n:x: 1\n--\nifdef::x[]\n\nset\nendif::[]");
                let doc = parse_with_files(&source, []);

                assert_eq!(outline(&doc).ends_with("set"), sets, "{source}");
            }

            // An entry in a directive is read the same way.
            let doc = parse_with_files("para\nifndef::y[:x: 1]\nifdef::x[set]", []);
            assert_eq!(outline(&doc), "para\n:x: 1");

            // As is a delimiter, whatever spaces follow it.
            let doc = parse_with_files("----\ncode\nifndef::y[---- ]\n:x: 1\nifdef::x[set]", []);
            assert!(outline(&doc).ends_with("set"));

            // A directive that is replaced with a line of text leaves a
            // paragraph open as well, there and in the rest of the body.
            for above in ["include::none.adoc[]", "= T\n\ninclude::none.adoc[]"] {
                let doc = parse_with_files(&format!("{above}\n:x: 1\nifdef::x[set]"), []);
                assert!(outline(&doc).ends_with(":x: 1"), "{above}");

                let doc = Parser::default().parse(&format!("{above}\n:x: 1\nifdef::x[set]"));
                assert!(outline(&doc).ends_with(":x: 1"), "{above}");
            }
        }

        /// The header is read a bounded number of times, however many
        /// directives and entries it holds, so a long header still takes
        /// linear time.
        #[test]
        fn long_header_takes_roughly_linear_time() {
            assert_roughly_linear("directives in a header", 2_000, |n| {
                let mut source = String::from("= T\nJane Doe\nv1.0\n");
                for i in 0..n {
                    source.push_str(&format!(
                        "ifdef::author[:a{i}: {{firstname}}]\n:b{i}: {{revnumber}}\n// c\n"
                    ));
                }
                source.push_str("\nifeval::[\"{a0}\" == \"Jane\"]\nok\nendif::[]");

                let (doc, elapsed) = timed_parse(&source);
                assert_eq!(outline(&doc), "ok");
                elapsed
            });

            assert_roughly_linear("directives in a first block", 2_000, |n| {
                let source = format!("para\n{}", "ifndef::authorcount[x]\n".repeat(n));

                let (doc, elapsed) = timed_parse(&source);
                assert_eq!(outline(&doc), "para\nx");
                elapsed
            });
        }
    }
}
