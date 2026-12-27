use std::{
    borrow::Cow,
    cell::{Cell, RefCell},
    sync::{Arc, LazyLock},
};

// `ahash`'s `HashMap`/`HashSet`, not `std`'s: a drop-in replacement (same API,
// same per-process-random keying and so the same resistance to a
// crafted-input hash-flooding attack — `ahash::RandomState`'s default seeds
// itself from `getrandom`, exactly as `std`'s `RandomState` does) that is
// substantially faster to hash into for the short string keys an attribute
// name always is. `attribute_value`/`is_attribute_set`/`has_attribute` are
// among the hottest calls in the crate — every substitution step queries a
// document attribute at least once per level — so the table these three read
// is worth the one non-`std` dependency.
use ahash::{HashMap, HashMapExt, HashSet, HashSetExt};
use regex::Regex;

use crate::{
    Document, HasSpan, Span,
    blocks::{SectionNumber, SectionType, metadata::CarriedTitle},
    content::{OwnedContent, SubstitutionGroup, XrefSegment, XrefTemplatePiece},
    document::{
        Attribute, Catalog, CatalogAssets, CatalogCheckpoint, DuplicateIdError, FootnoteEntry,
        InterpretedValue, RefType, TakenFootnotes, TocMode,
        title_freeze::{FrozenTitles, TitleFreezeState},
    },
    parser::{
        AttrMap, AttributeValue, DatetimeContext, DefaultPathResolver, DocinfoFileHandler,
        ExpansionCharge, HtmlInlineRenderer, ImageFileHandler, IncludeFileHandler, InlineRenderer,
        IntrinsicAttributeOptions, ModificationContext, PathResolver, ReferenceTime, RenderConfig,
        RenderContext, RenderSnapshot, ResolvedAttributes, SafeMode, SourceLine, SourceMap,
        SvgFileHandler, XrefSignifier,
        attribute_expansion::{AttributeExpansionBudget, DEFAULT_MAX_ATTRIBUTE_EXPANSION_SIZE},
        built_in_attrs::{
            built_in_attr, built_in_default_values, derived_backend_value,
            inactive_safe_mode_flag_lock, is_character_replacement, is_derived_backend_value,
            max_attribute_value_size_default, synthesized_attr, unset_reads_as_intrinsic,
            user_home_default,
        },
        is_datetime_attribute,
        preprocessor::{
            SharedIncludeBudget, preprocess, ruby_to_i, trim_trailing_whitespace_per_line,
        },
        safe_mode::masked_doc_path,
    },
    warnings::{Warning, WarningKind},
};

/// The [`Parser`] struct and its related structs allow a caller to configure
/// how AsciiDoc parsing occurs and then to initiate the parsing process.
///
/// # Configuration, not document state
///
/// A `Parser` is configuration: the attributes, safe mode, renderer and
/// handlers its builder methods establish. Everything a parse discovers about
/// a document belongs to the [`Document`] it returns, and is read from there:
///
/// - the document's attributes, with [`Document::attribute_value`],
///   [`Document::has_attribute`] and [`Document::is_attribute_set`];
/// - substitution of a caller-supplied fragment against those attributes, with
///   [`Document::apply_substitutions`].
///
/// The parser's own attribute getters ([`attribute_value`],
/// [`has_attribute`], [`is_attribute_set`]) and
/// [`apply_substitutions`](Self::apply_substitutions) are specified only for
/// the configured baseline: the built-in defaults plus what the builder API
/// set. What they report after a parse for an attribute the parsed document
/// assigned is unspecified, may change in any release, and should not be
/// relied on. (Today they still reflect the most recent parse until the next
/// one begins.) Not promising more is what leaves room for a later release to
/// keep per-parse state off the parser altogether, so that one configured
/// parser can be shared by reference.
///
/// [`attribute_value`]: Self::attribute_value
/// [`has_attribute`]: Self::has_attribute
/// [`is_attribute_set`]: Self::is_attribute_set
/// [`Document::attribute_value`]: crate::Document::attribute_value
/// [`Document::has_attribute`]: crate::Document::has_attribute
/// [`Document::is_attribute_set`]: crate::Document::is_attribute_set
/// [`Document::apply_substitutions`]: crate::Document::apply_substitutions
///
/// # Threads
///
/// A `Parser` is [`Send`] but deliberately not [`Sync`].
///
/// **One document's parse is not re-entrant.** [`parse`](Self::parse) takes
/// `&mut self`, and the state a parse builds up as it goes — the catalog,
/// counters, callouts, deferred warnings — lives on the parser behind
/// single-threaded interior mutability. Not being `Sync` keeps it that way: no
/// two threads can hold a `&Parser` at once.
///
/// **Many documents can be parsed at once**, one parser per thread. A `Parser`
/// can be moved to another thread, and cloning one shares (rather than copies)
/// its attribute tables, inline renderer, path resolver, and file handlers, so
/// a multi-document pipeline — an Antora-style site generator, say — can
/// configure one parser and give each worker its own clone. This is why the
/// handler traits ([`InlineRenderer`], [`PathResolver`],
/// [`IncludeFileHandler`], [`DocinfoFileHandler`], [`SvgFileHandler`], and
/// [`ImageFileHandler`]) require `Send + Sync`: the clones share each handler,
/// and may call it from several threads at the same time. A handler that keeps
/// mutable state (a cache, say) needs a [`Mutex`](std::sync::Mutex) or atomics
/// rather than a [`RefCell`] or [`Cell`].
///
/// The [`Document`] a parse returns is both `Send` and `Sync`, so finished
/// documents can be collected on one thread to build a cross-document index
/// and then resolved in parallel with
/// [`Document::resolve_references`], which needs no parser: each document
/// keeps the configuration it was parsed with.
///
/// ```
/// use asciidoc_parser::{Parser, SafeMode};
///
/// let template = Parser::default().with_safe_mode(SafeMode::Server);
/// let sources = ["= One\n\n== Intro", "= Two\n\n== Start"];
///
/// let docs: Vec<_> = std::thread::scope(|s| {
///     let workers: Vec<_> = sources
///         .iter()
///         .map(|source| {
///             let mut parser = template.clone();
///             s.spawn(move || parser.parse_deferred(source))
///         })
///         .collect();
///
///     workers.into_iter().map(|w| w.join().unwrap()).collect()
/// });
///
/// assert_eq!(docs.len(), 2);
/// ```
///
/// A `Parser` cannot be shared between threads by reference:
///
/// ```compile_fail
/// fn assert_sync<T: Sync>() {}
/// assert_sync::<asciidoc_parser::Parser>();
/// ```
///
/// [`InlineRenderer`]: crate::parser::InlineRenderer
/// [`PathResolver`]: crate::parser::PathResolver
/// [`IncludeFileHandler`]: crate::parser::IncludeFileHandler
/// [`DocinfoFileHandler`]: crate::parser::DocinfoFileHandler
/// [`SvgFileHandler`]: crate::parser::SvgFileHandler
/// [`ImageFileHandler`]: crate::parser::ImageFileHandler
/// [`Document`]: crate::Document
/// [`Document::resolve_references`]: crate::Document::resolve_references
#[derive(Clone, Debug)]
pub struct Parser {
    /// Per-parser attribute values: **only** the attributes this parser has
    /// defined, overridden, or explicitly unset. The large set of built-in
    /// defaults is *not* copied in here; [`attribute_value`] falls back to the
    /// shared built-in table (see [`built_in_attrs`]) on a lookup miss, so
    /// creating or cloning a parser allocates nothing per built-in attribute.
    ///
    /// A per-parser entry always shadows the built-in default of the same name,
    /// including an [`Unset`](InterpretedValue::Unset) tombstone that records a
    /// built-in having been unset. The map is a persistent [`AttrMap`], so a
    /// parser clone (e.g. for a nested AsciiDoc table cell) or an attribute
    /// snapshot shares it structurally, and a later modification copies only
    /// the trie path to the changed entry rather than the whole table.
    ///
    /// [`attribute_value`]: Self::attribute_value
    /// [`built_in_attrs`]: super::built_in_attrs
    pub(crate) attribute_values: AttrMap<AttributeValue>,

    /// The inline trees of the attribute values that were written as a `pass:`
    /// macro with substitutions, by attribute name, for
    /// [`Document::attribute_inlines`](crate::Document::attribute_inlines).
    ///
    /// Only an attribute entry updates this table, so an entry in it can
    /// outlive the value it was built for. A reader must therefore use one only
    /// if its rendered form is still the attribute's value.
    pub(crate) attribute_contents: AttrMap<Arc<OwnedContent>>,

    /// The configured baseline of [`attribute_values`](Self::attribute_values):
    /// a snapshot of the API-established attributes as of the last builder
    /// call, with none of the attributes a document discovers during
    /// parsing.
    ///
    /// [`parse_deferred`](Self::parse_deferred) restores
    /// [`attribute_values`](Self::attribute_values) from this at the start of
    /// every parse, so a `Parser` reused across documents returns to its
    /// configured baseline between parses rather than leaking one document's
    /// header assignments into the next. It is refreshed (by
    /// [`capture_attribute_baseline`](Self::capture_attribute_baseline)) after
    /// each attribute-configuring builder call, so reconfiguring a `Parser`
    /// between parses is honored. Shared structurally for the same reason as
    /// [`attribute_values`](Self::attribute_values), so tracking it costs only
    /// an `O(1)` [`AttrMap`] clone.
    ///
    /// [`attribute_values`]: Self::attribute_values
    pub(crate) baseline_attribute_values: AttrMap<AttributeValue>,

    /// Default values for attributes if "set." Immutable after construction and
    /// shared via [`Arc`] (never copied per parser).
    default_attribute_values: Arc<HashMap<String, String>>,

    /// Specifies how the basic raw text of a simple block will be converted to
    /// the format which will ultimately be presented in the final output.
    ///
    /// Typically this is an [`HtmlInlineRenderer`] but clients may
    /// provide alternative implementations.
    pub(crate) renderer: Arc<dyn InlineRenderer>,

    /// Specifies the name of the primary file to be parsed.
    pub(crate) primary_file_name: Option<String>,

    /// The parse-wide configuration a render reads: the path resolver and the
    /// image/SVG file handlers.
    ///
    /// Bundled behind one [`Arc`] because every substituted content retains a
    /// reference to it (see `Content::render_snapshot`), so that content can be
    /// rendered again after the parse without the parser. Bundling it keeps
    /// that to one pointer per content instead of three. A builder method that
    /// replaces one of its handlers copies the bundle on write, so a parser
    /// cloned from a configured template shares the template's bundle until
    /// either of them is reconfigured.
    ///
    /// The path resolver defaults to [`DefaultPathResolver`]; a host can
    /// substitute custom path/URL rewriting via
    /// [`with_path_resolver`](Self::with_path_resolver). Without an SVG file
    /// handler, inline SVG images fall back to rendering their alt text;
    /// without an image file handler, images that `data-uri` asks to embed
    /// fall back to an ordinary web path.
    pub(crate) render_config: Arc<RenderConfig>,

    /// Handler for resolving include:: directives.
    pub(crate) include_file_handler: Option<Arc<dyn IncludeFileHandler>>,

    /// Handler for resolving docinfo files. If absent, no docinfo content is
    /// resolved.
    pub(crate) docinfo_file_handler: Option<Arc<dyn DocinfoFileHandler>>,

    /// Whether referenced images are recorded in the document catalog as they
    /// are encountered (Asciidoctor's `catalog_assets` API option). When
    /// `false` (the default), the `image:`/`image::` macros do not populate
    /// [`Catalog::images`](crate::document::Catalog::images).
    pub(crate) catalog_assets: bool,

    /// The safe mode under which the document is parsed and rendered. Controls
    /// security-sensitive rendering behavior (such as whether an interactive
    /// SVG image is rendered as an `<object>` element). Defaults to
    /// [`SafeMode::Secure`].
    pub(crate) safe: SafeMode,

    /// Document catalog for tracking referenceable elements during parsing.
    /// This is created during parsing and transferred to the Document when
    /// complete.
    ///
    /// Wrapped in a [`RefCell`] so that anchors and references discovered deep
    /// inside inline substitution (where only a shared `&Parser` is available,
    /// e.g. within a regex [`Replacer`](regex::Replacer)) can still be
    /// registered.
    catalog: RefCell<Catalog>,

    /// Most recently-assigned section number.
    pub(crate) last_section_number: SectionNumber,

    /// Most recently-assigned appendix section number.
    pub(crate) last_appendix_section_number: SectionNumber,

    /// How many book parts have been numbered so far (by `partnums`); a
    /// numbered part's numeral is the Roman form of its position in that
    /// count.
    pub(crate) last_part_number: u32,

    /// The `sectnumlevels` depth in effect, as
    /// [`resolve_sectnumlevels`](Self::resolve_sectnumlevels) reads it: cached
    /// at the end of the document header and refreshed by a body assignment.
    /// Signed, since a negative value is kept as it is.
    pub(crate) sectnumlevels: i64,

    /// Section type of outermost section. (Used to determine whether to number
    /// child sections as a normal section or appendix.)
    pub(crate) topmost_section_type: SectionType,

    /// Whether the section being parsed sits inside a special section (one
    /// with a style such as `preface` or `glossary`) and, if so, whether that
    /// special section is numbered.
    ///
    /// `None` outside any special section. A section nested in a special
    /// section is numbered only when its parent is, so this is saved and
    /// restored around each section body.
    pub(crate) enclosing_special_section_numbered: Option<bool>,

    /// The number that a numbered section in the body being parsed extends
    /// with its own numeral: the number of the section whose body it is (empty
    /// at the top of a document or nested document, and inside a level-0
    /// part).
    ///
    /// A section's number has one more component than its parent's, or just
    /// one when it is a level-1 section or its parent is the document,
    /// regardless of how many heading levels it skips (mirroring Asciidoctor's
    /// `Section#sectnum`). A component contributed by an unnumbered ancestor
    /// (one written before `sectnums` was set) is left blank, as Asciidoctor
    /// does (`.1.`). The components are the ancestors' own numerals, which are
    /// not always their ordinals: a chapter's comes from the `chapter-number`
    /// counter. Saved and restored around each section body.
    pub(crate) enclosing_section_number: SectionNumber,

    /// True while parsing the direct block children of a section that carries
    /// the `bibliography` style.
    ///
    /// A top-level unordered list parsed in this scope implicitly inherits the
    /// `bibliography` style (matching Asciidoctor), even without its own
    /// `[bibliography]` attribute. The flag is saved and restored around each
    /// section body, so a non-bibliography subsection clears it for its own
    /// children (the style does not propagate into subsections).
    pub(crate) parsing_bibliography_section_body: bool,

    /// True while parsing the body of a delimited block (an example, sidebar,
    /// or open block, a quote block, or a Markdown-style blockquote).
    ///
    /// A section heading is only recognized at the document top level or within
    /// another section's body. Inside a delimited block a `== …` line is
    /// literal content — a paragraph — not a section (matching Asciidoctor,
    /// which only creates sections when the parent context is the document
    /// or a section). A discrete heading, by contrast, is an ordinary block
    /// and remains valid in these contexts, so it is not suppressed by this
    /// flag. The flag is saved and restored around each delimited-block body so
    /// nesting is handled correctly. An AsciiDoc table cell is a nested
    /// document
    /// (see [`nested_document_depth`](Self::nested_document_depth)) where
    /// sections are again allowed, so the cell parse clears this flag (also
    /// saved and restored) rather than inheriting a delimited-block context
    /// from a table that happens to sit inside one.
    pub(crate) in_delimited_block: bool,

    /// True while the principal text of a bibliography list item is being
    /// substituted.
    ///
    /// Read through a shared `&Parser` by the macros substitution step so it
    /// recognizes a leading bibliography anchor (`[[[id]]]`). It is wrapped in
    /// a [`Cell`] because the substitution code paths (e.g. a regex
    /// [`Replacer`](regex::Replacer)) only hold a shared reference to the
    /// parser.
    pub(crate) in_bibliography_list_item: Cell<bool>,

    /// A block title carried over from a section heading to the first block
    /// parsed after it.
    ///
    /// A block title above a section heading does not title the section; it is
    /// carried over to the first block inside the section (matching
    /// Asciidoctor, where the block-attribute hash holding the title is passed
    /// through to the section body's first block). `SectionBlock::parse`
    /// stashes the title here and the next block parsed claims it —
    /// which may be a nested section, re-stashing it for *its* first block, or
    /// (when the section body is empty) a sibling section reached after the
    /// stashing section ends. A block with a title of its own wins over the
    /// carried title, which is then discarded.
    ///
    /// The title is carried as unsubstituted text, since Asciidoctor converts
    /// it for the block that claims it: with that block's caption number, and
    /// not at all if no block does. That block has no `title_source`, the same
    /// shape as a title supplied via a `title=` attribute.
    pub(crate) pending_block_title: Option<CarriedTitle>,

    /// Parse-time, demand-driven title cross-reference state — see
    /// `document::title_freeze` (issue #1110).
    title_freeze: TitleFreezeState,

    /// Live values of [counter] attributes, keyed by counter name (e.g.
    /// `index`, `example-number`, `table-number`).
    ///
    /// A counter is a specialized document attribute: its value is *also* the
    /// value of the document attribute of the same name. Counters are resolved
    /// (and advanced) deep inside the attribute-reference substitution step,
    /// where only a shared `&Parser` is available, so the new value is recorded
    /// here through a [`RefCell`] and read back as an attribute by
    /// [`attribute_value()`]. An explicit attribute assignment to a counter's
    /// name supersedes this overlay (and is what allows `:!name:` to reset a
    /// counter), so every attribute setter clears the matching entry.
    ///
    /// Captioned blocks (example, table, …) are numbered with this same
    /// mechanism: each context's caption number is the counter named
    /// `<context>-number`, mirroring Asciidoctor's `Document#counter`.
    ///
    /// [counter]: https://docs.asciidoctor.org/asciidoc/latest/attributes/counters/
    /// [`attribute_value()`]: Self::attribute_value
    pub(crate) counter_values: RefCell<AttrMap<String>>,

    /// Running state for inline `{counter:…}` / `{counter2:…}` counters whose
    /// target attribute is *locked* (API-set or a locked built-in).
    ///
    /// Such a counter must keep advancing across repeated references, but it
    /// must not overwrite the locked attribute's readable value — so its
    /// sequence is tracked here rather than in the readable
    /// [`counter_values`](Self::counter_values) overlay. This mirrors
    /// Asciidoctor's `Document#counter`, which advances `@counters` while
    /// leaving `@attributes` untouched for a locked attribute (see
    /// [`counter_impl`](Self::counter_impl)). A captioning counter is exempt:
    /// its value is committed to the readable overlay even when locked.
    ///
    /// Accepted limitation: a locked inline counter tracks its sequence here
    /// while a captioning counter tracks it in
    /// [`counter_values`](Self::counter_values), so the two sequences diverge
    /// when the *same* locked attribute is advanced both ways in one document
    /// (e.g. an API-locked `example-number` driven by both example blocks and
    /// inline `{counter:example-number}` references) — Asciidoctor keeps a
    /// single `@counters` sequence shared across both. This is left unmatched
    /// deliberately. The scenario — API-locking a `<context>-number` attribute
    /// *and* mixing caption and inline use — is pathological, and exact parity
    /// is unreachable regardless: this crate resolves inline counters during
    /// parsing, whereas Asciidoctor advances captions during parsing but inline
    /// references during conversion, so the two sequences interleave
    /// differently no matter how the state is stored. Unifying the maps would
    /// therefore add read-path complexity (the gate would have to be threaded
    /// through [`ResolvedAttributes`] too) without actually matching
    /// Asciidoctor's output here.
    pub(crate) locked_counter_values: RefCell<HashMap<String, String>>,

    /// Canonical names of attributes that are locked against modification from
    /// the document body for the current scope.
    ///
    /// An AsciiDoc table cell creates a nested document that inherits the
    /// parent document's attributes. An attribute that is *set* in the
    /// parent _cannot_ be modified inside the cell (matching Asciidoctor,
    /// which here diverges from the spec's "set or explicitly unset" wording),
    /// so while a cell is being parsed every inherited attribute name
    /// (other than a handful of exceptions) is recorded here and a body
    /// attribute assignment to such a name is silently ignored. The set is
    /// saved and restored around each cell, so the lock applies only within
    /// the cell (and nests correctly).
    ///
    /// The overwhelming majority of locked names are built-in attributes, whose
    /// names are already `&'static str`, so entries are stored as
    /// [`Cow<'static, str>`]: a built-in is locked with a borrowed static name
    /// (no allocation), and only a genuinely dynamic (parent-defined) name is
    /// owned. This keeps the per-cell rebuild — which runs once for every
    /// AsciiDoc cell — from allocating a `String` per built-in attribute.
    pub(crate) locked_attribute_names: HashSet<Cow<'static, str>>,

    /// Number of AsciiDoc table cells currently being parsed in the call stack.
    ///
    /// An AsciiDoc table cell creates a nested, standalone AsciiDoc document.
    /// While that document is being parsed this counter is greater than zero,
    /// which (matching Asciidoctor's `Document#nested?`) changes the default
    /// cell separator of any table found inside from the vertical bar (`|`) to
    /// the exclamation mark (`!`), so a nested table needs no explicit
    /// `separator` attribute. The counter is incremented and decremented around
    /// each AsciiDoc cell, so it nests correctly.
    pub(crate) nested_document_depth: usize,

    /// Number of privately-owned sub-sources currently being parsed in the call
    /// stack.
    ///
    /// A Markdown-style blockquote and an AsciiDoc table cell parse their
    /// blocks from an owned source string whose byte offsets do not map to
    /// the primary document source. A footnote defined while such a
    /// sub-source is being substituted therefore cannot record a
    /// document-relative location for its cross-reference warning;
    /// `define_footnote` reads this counter to detect that case and leave
    /// the location unset (see
    /// [`FootnoteEntry::location`](crate::document::FootnoteEntry)). It is incremented
    /// and decremented around each owned sub-source parse, so it nests
    /// correctly.
    ///
    /// Unlike [`nested_document_depth`](Self::nested_document_depth), this also
    /// counts Markdown-style blockquotes (which are not nested documents), so
    /// the two cannot be merged.
    pub(crate) owned_subsource_depth: usize,

    /// How much of the document's total include budget (`max-include-count`
    /// and `max-include-size`) has been spent so far. It lives on the parser,
    /// not on a single preprocessor pass, because an AsciiDoc table cell is
    /// preprocessed in a pass of its own and must draw on the same budget as
    /// the rest of the document. Each pass runs on a clone of the parser, so
    /// the budget is shared through a [`SharedIncludeBudget`] rather than
    /// copied; [`parse_deferred`](Self::parse_deferred) replaces it with a fresh one at
    /// the start of each parse, which also detaches it from any clone.
    pub(crate) include_budget: SharedIncludeBudget,

    /// Number of nested block-parsing scopes currently open on the call stack.
    ///
    /// Every level of block nesting — a delimited block's body, a section body,
    /// an AsciiDoc table cell, a nested list — is parsed by a fresh recursive
    /// descent (through [`parse_blocks_until`] or
    /// [`ListBlock::parse_inside_list`]) that consumes native stack. Without a
    /// bound, a small crafted document (strictly-increasing delimiters, or
    /// deeply-nested list markers) drives arbitrarily deep recursion and
    /// overflows the stack — an *uncatchable* abort that takes down the whole
    /// host process, not just the parse. This counter is incremented on entry
    /// to each such scope and decremented on exit; when it would exceed
    /// [`max_block_nesting`](Self::max_block_nesting) the over-nested content
    /// is truncated with a [`MaxBlockNestingExceeded`] warning instead of
    /// being descended into (see issue #885).
    ///
    /// [`parse_blocks_until`]: crate::blocks::parse_utils::parse_blocks_until
    /// [`ListBlock::parse_inside_list`]: crate::blocks::ListBlock
    /// [`MaxBlockNestingExceeded`]:
    /// crate::warnings::WarningKind::MaxBlockNestingExceeded
    pub(crate) block_nesting_depth: usize,

    /// The block-nesting cap ([`max_block_nesting`](Self::max_block_nesting))
    /// resolved once per document, so the guard consulted on *every*
    /// [`parse_blocks_until`] scope entry is a plain integer compare rather
    /// than a document-attribute lookup (a `RefCell` borrow, several map
    /// lookups, a string clone, and a parse) on that hot path.
    ///
    /// `max-block-nesting` is API-only, so its value cannot change mid-parse;
    /// [`parse_deferred`](Self::parse_deferred) refreshes this from the
    /// resolved attribute at the start of each parse. It is seeded with the
    /// built-in default so a block parser invoked directly in a unit test
    /// (bypassing `parse_deferred`) still sees the right cap.
    ///
    /// [`parse_blocks_until`]: crate::blocks::parse_utils::parse_blocks_until
    pub(crate) block_nesting_limit: usize,

    /// The attribute-expansion limit
    /// ([`max_attribute_expansion_size`](Self::max_attribute_expansion_size))
    /// resolved once per document, like
    /// [`block_nesting_limit`](Self::block_nesting_limit): it is consulted on
    /// every resolved attribute reference, and the attribute is API-only, so
    /// it cannot change mid-parse. `None` means no limit. Seeded with the
    /// built-in default so a substitution run directly in a unit test
    /// (bypassing `parse_deferred`) sees the same limit a parse would;
    /// [`apply_substitutions`](Self::apply_substitutions) resolves it afresh
    /// for its own call.
    attribute_expansion_limit: Cell<Option<usize>>,

    /// How much of [`attribute_expansion_limit`](Self::attribute_expansion_limit)
    /// this parse has spent — see [`AttributeExpansionBudget`] and
    /// [`charge_attribute_expansion`](Self::charge_attribute_expansion).
    attribute_expansion: Cell<AttributeExpansionBudget>,

    /// How many passthrough bodies are being built one inside another right
    /// now.
    ///
    /// A passthrough body whose substitution list includes `macros` is built by
    /// a nested inline build that extracts passthroughs again, and escaping
    /// each closing `]` lets a crafted document nest those builds without
    /// bound — each one a native stack frame chain, so enough of them abort the
    /// process. The passthrough step increments this on entry to each such
    /// build and restores it on exit; at
    /// [`MAX_PASSTHROUGH_NESTING`](Self::MAX_PASSTHROUGH_NESTING) it builds the
    /// body without `macros` instead, with a [`MaxPassthroughNestingExceeded`]
    /// warning (see issue #1500).
    ///
    /// A [`Cell`] because the inline builder holds only a shared `&Parser`.
    /// The step always restores the value it found, so it is back at `0`
    /// whenever no build is running and needs no per-parse reset.
    ///
    /// [`MaxPassthroughNestingExceeded`]:
    /// crate::warnings::WarningKind::MaxPassthroughNestingExceeded
    pub(crate) passthrough_nesting_depth: Cell<usize>,

    /// Source map of the document currently being parsed, populated by
    /// [`Document::parse`] for the duration of the parse (and `None` outside
    /// it).
    ///
    /// Block parsing works from the *preprocessed* source, so a span's line
    /// number is relative to that flattened source rather than to the original
    /// input file(s). An AsciiDoc table cell whose first line is an `include::`
    /// directive re-runs the preprocessor over the cell's content: to report an
    /// unresolved directive against the file and line where it *originally*
    /// appeared (rather than "(root file)"), the cell must map its position in
    /// the preprocessed source back through this map. It is only consulted
    /// while parsing the top-level document (`nested_document_depth == 0`),
    /// where a cell's span still refers to that source.
    ///
    /// [`Document::parse`]: crate::Document
    pub(crate) source_map: Option<Arc<SourceMap>>,

    /// Stack of source maps for the include-expanded (owned) AsciiDoc table
    /// cells currently being parsed in the call stack (innermost last).
    ///
    /// An AsciiDoc cell whose first line is an `include::` directive is parsed
    /// from a private, preprocessor-expanded copy of its content rather than
    /// from the document source. While that owned copy is being parsed a span's
    /// line number no longer indexes the document
    /// [`source_map`](Self::source_map); it indexes the owned copy instead.
    /// Each owned cell's own source map (produced by re-running the
    /// preprocessor over its content) is pushed here for the duration of
    /// its parse, so a directive buried inside the owned content can still
    /// be mapped back to the file and line it *originally* came from —
    /// needed to name that file in the "Unresolved directive" message and
    /// to report the warning's true cursor via
    /// [`Warning::origin`](crate::warnings::Warning::origin).
    ///
    /// The stack is empty while parsing the top-level document (and while
    /// parsing a *borrowed* cell, which keeps document spans). It is non-empty
    /// exactly when a span's line indexes an owned copy rather than the
    /// document, which the source-map lookup uses to decide which map to
    /// consult. It is pushed and popped around each owned-cell parse, so it
    /// nests correctly.
    pub(crate) owned_cell_source_maps: Vec<Arc<SourceMap>>,

    /// Warnings raised by an `include::` directive buried inside an owned
    /// (include-expanded) AsciiDoc table cell, each already resolved to the
    /// `(file, line)` where the directive originally appeared.
    ///
    /// Such a warning is raised deep inside the owned cell's parse, where the
    /// only spans available borrow the owned copy and cannot escape it, and no
    /// document span maps to the directive. It is therefore recorded here (in a
    /// lifetime-free, pre-resolved form) and drained once an enclosing
    /// document-level cell can anchor it to a real document span while carrying
    /// its true origin (see
    /// [`Warning::origin`](crate::warnings::Warning::origin)).
    ///
    /// Wrapped in a [`RefCell`] only for symmetry with the other deferred
    /// warning buffers; it is mutated through `&mut self`-free helpers so the
    /// owned-cell parse (which holds the parser mutably) can still record into
    /// it from within a `self_cell` construction closure.
    owned_cell_warnings: RefCell<Vec<ResolvedWarning>>,

    /// Catalog of callout numbers registered by verbatim blocks, used to
    /// validate the callout lists that annotate them.
    ///
    /// Wrapped in a [`RefCell`] because callouts are registered deep inside the
    /// callouts substitution step, where only a shared `&Parser` is available.
    callouts: RefCell<CalloutCatalog>,

    /// Warnings produced while replacing attribute references (e.g. a reference
    /// to a missing attribute when `attribute-missing` is `warn`).
    ///
    /// Wrapped in a [`RefCell`] because attribute references are replaced deep
    /// inside the attributes substitution step, where only a shared `&Parser`
    /// is available. Each entry stores the byte offset and length of the source
    /// span the warning refers to (rather than a borrowed
    /// [`Span`], which the lifetime-free `Parser` cannot
    /// hold), so the warnings can be turned into
    /// spanned [`Warning`]s once the document's owned source is available.
    substitution_warnings: RefCell<Vec<DeferredWarning>>,

    /// Recognition diagnostics the single-pass builder raised, awaiting
    /// transplant onto the real parser — see
    /// [`record_builder_diagnostic`](Self::record_builder_diagnostic) for why
    /// these are kept apart from
    /// [`substitution_warnings`](Self::substitution_warnings).
    builder_diagnostics: RefCell<Vec<DeferredWarning>>,

    /// An optional fixed reference time that pins the clock used to compute the
    /// time-dependent document attributes (`docdate`, `doctime`, `docdatetime`,
    /// `docyear`, and their `local*` siblings), for reproducible output.
    ///
    /// When set, it supersedes both the real wall clock and the
    /// `SOURCE_DATE_EPOCH` environment variable as the value of "now" (which
    /// drives the `local*` attributes and, absent an [`input_mtime`], the
    /// `doc*` attributes too). See [`with_reference_time`] and
    /// [`resolve_datetime_attribute`].
    ///
    /// [`input_mtime`]: Self::input_mtime()
    /// [`with_reference_time`]: Self::with_reference_time
    /// [`resolve_datetime_attribute`]: Self::resolve_datetime_attribute
    reference_time: Option<ReferenceTime>,

    /// An optional fixed modification time of the source document, pinning the
    /// clock that drives the `doc*` attributes (`docdate`, `doctime`,
    /// `docdatetime`, `docyear`) specifically.
    ///
    /// This mirrors Asciidoctor's `input_mtime` option: the `local*` attributes
    /// continue to track "now", while the `doc*` attributes reflect this source
    /// modification time. See [`with_input_mtime`] and
    /// [`resolve_datetime_attribute`].
    ///
    /// [`with_input_mtime`]: Self::with_input_mtime
    /// [`resolve_datetime_attribute`]: Self::resolve_datetime_attribute
    input_mtime: Option<ReferenceTime>,

    /// The reference instants used to compute the time-dependent document
    /// attributes, captured lazily the first time one of those attributes is
    /// read during a parse (and reset at the start of each parse).
    ///
    /// The time-dependent attributes are *not* materialized into
    /// [`attribute_values`](Self::attribute_values); instead they are resolved
    /// on demand from this context (see
    /// [`resolve_datetime_attribute`](Self::resolve_datetime_attribute)). A
    /// parse that never references one therefore does no clock, environment, or
    /// allocation work for them, and repeated reads within a parse observe a
    /// single consistent instant.
    ///
    /// Wrapped in a [`RefCell`] because the capture happens through the shared
    /// `&Parser` attribute readers (which the substitution code paths reach
    /// with only a shared reference).
    datetime_context: RefCell<Option<DatetimeContext>>,

    /// The title of the document being parsed, as its header left it: the
    /// text a cross reference to the document as a whole (`<<#>>`) shows. See
    /// [`reference_title`](Self::reference_title). `None` until the header
    /// has been parsed, and for a document without a title. Reset at the
    /// start of every parse.
    document_title: Option<String>,

    /// The outermost document's ID, with its `reftext` attribute as its header
    /// left it: the one that the catalog's reference text for that ID was made
    /// from. `None` until the header has been parsed, or when the document has
    /// no ID. See [`document_reftext_has_changed`].
    ///
    /// [`document_reftext_has_changed`]: Self::document_reftext_has_changed
    document_id: Option<(String, Option<String>)>,

    /// The outermost document's `reftext` attribute where the AsciiDoc table
    /// cell being parsed stands. The cell's own document may give itself
    /// another one, which a reference to the outermost document does not show.
    /// See [`document_reftext`](Self::document_reftext).
    enclosing_reftext: Option<String>,

    /// What the document being parsed, or the nested document of the AsciiDoc
    /// table cell being parsed, knows about its `title` attribute besides the
    /// value the attribute table holds. See [`TitleAttribute`].
    title_attribute: TitleAttribute,

    /// The outermost document's `title` attribute where the AsciiDoc table cell
    /// being parsed stands, as text converted with the body sees it. See
    /// [`document_title_attribute`](Self::document_title_attribute).
    enclosing_title: Option<String>,

    /// The same, as text converted during the parse sees it.
    enclosing_parse_title: Option<String>,

    /// When the text being substituted is converted. See [`TitleTiming`].
    title_timing: TitleTiming,
}

/// What is known about the `title` attribute of the document being parsed,
/// besides its value in the attribute table.
///
/// The table holds what text converted with the body sees: Asciidoctor deletes
/// the attribute just before it converts the body (`Document#content`), and
/// then sets it again wherever the body has an entry for it. While Asciidoctor
/// *parses* the body, the value from the header is still in place. A few things
/// are worked out then, and this is what they need.
#[derive(Clone, Debug, Default)]
pub(crate) struct TitleAttribute {
    /// The attribute as the header left it, unless it was unset.
    header: Option<AttributeValue>,

    /// Whether an entry in the body has set or unset the attribute since, so
    /// that the attribute table is right for the parse as well.
    changed_in_body: bool,
}

/// When Asciidoctor converts a piece of text, which decides the `title`
/// attribute that the text sees (see [`TitleAttribute`]).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) enum TitleTiming {
    /// With the body, after the header's value has been deleted.
    #[default]
    Body,

    /// While the document is parsed: a heading whose ID is generated from it.
    Parse,

    /// After the parse and before the body: a heading that an automatically
    /// placed table of contents lists. The attribute is as the header left it.
    TableOfContents,
}

// `Parser` is `Send` (see "Threads" in its docs). Pinned at compile time so a
// field that is not — an `Rc`, or a handler trait object without `Send + Sync`
// — fails the build here rather than in a downstream crate. That it is *not*
// `Sync` is pinned by a `compile_fail` example in the same docs. (A bounded
// struct rather than the usual `fn assert_send<T: Send>()`: a function that is
// only ever evaluated at compile time shows up as uncovered.)
const _: () = {
    struct AssertSend<T: Send>(std::marker::PhantomData<T>);
    let _ = AssertSend::<Parser>(std::marker::PhantomData);
};

/// A warning recorded in a form that does not borrow the source so it can live
/// on the [`Parser`] (or be returned from preprocessing), to be reconstituted
/// into a spanned [`Warning`] once the document's owned source is available.
///
/// This is used both for warnings raised while replacing attribute references
/// and for warnings raised during preprocessing (e.g. an unresolved include
/// directive). The `offset`/`len` pair locates the relevant text within the
/// (preprocessed) document source.
#[derive(Clone, Debug)]
pub(crate) struct DeferredWarning {
    /// Byte offset into the document source of the span this warning refers to.
    pub(crate) offset: usize,

    /// Byte length of the span this warning refers to.
    pub(crate) len: usize,

    /// The type of warning, already carrying any owned data it needs (such as
    /// the missing attribute's name).
    pub(crate) warning: WarningKind,

    /// A pre-resolved originating `(file, line)` for this warning, carried
    /// through to [`Warning::origin`].
    ///
    /// This is `None` for warnings that point at real (emitted) output: their
    /// [`offset`](Self::offset)/[`len`](Self::len) span resolves the location
    /// through the document source map. It is `Some` for a preprocessor
    /// directive that produces no output of its own — a malformed or
    /// unterminated conditional directive — where there is no output span to
    /// resolve against, so the directive's own file and line are recorded here
    /// directly (the `offset`/`len` span is then only a best-effort anchor).
    ///
    /// [`Warning::origin`]: crate::warnings::Warning::origin
    pub(crate) origin: Option<SourceLine>,
}

/// Parser state recorded before a speculative look-ahead. See
/// [`Parser::look_ahead_checkpoint`].
#[derive(Clone, Debug)]
pub(crate) struct LookAheadCheckpoint {
    counter_values: AttrMap<String>,
    locked_counter_values: HashMap<String, String>,
    catalog: CatalogCheckpoint,
    substitution_warnings: usize,
    attribute_expansion: AttributeExpansionBudget,
}

/// Parser state recorded before a block title was substituted, so that it can
/// be substituted again as if at the same point. See
/// [`Parser::title_replay`].
#[derive(Debug)]
pub(crate) struct TitleReplay {
    attribute_values: AttrMap<AttributeValue>,
    attribute_contents: AttrMap<Arc<OwnedContent>>,
    counter_values: AttrMap<String>,
    locked_counter_values: HashMap<String, String>,

    /// The state of the catalog.
    catalog: CatalogCheckpoint,

    /// The state of the catalog after the title was substituted.
    catalog_after: CatalogCheckpoint,

    /// What the title registered in the catalog.
    assets: CatalogAssets,

    /// Which of the substitution warnings the title caused.
    warnings: std::ops::Range<usize>,
}

/// What substituting a title again gives. See [`Parser::replay_title`].
struct ReplayedTitle<R> {
    result: R,
    assets: CatalogAssets,
    warnings: Vec<DeferredWarning>,
}

/// The counter that numbers footnotes.
const FOOTNOTE_NUMBER: &str = "footnote-number";

/// Which values a title that is substituted again refers to. See
/// [`Parser::replay_title`].
#[derive(Debug)]
pub(crate) enum TitleValues {
    /// The ones from before the title was substituted the first time, except
    /// that the attribute `name` holds `number`.
    Before { name: String, number: String },

    /// The current ones. Only a counter still has its value from before the
    /// first time, unless it numbers captions.
    Now,
}

/// The attributes that hold the number of the latest captioned block of some
/// context.
pub(crate) const CAPTION_NUMBERS: [&str; 4] = [
    "example-number",
    "figure-number",
    "listing-number",
    "table-number",
];

/// A warning whose location is already resolved to an originating
/// `(file, line)`, independent of any source map.
///
/// Used for a warning raised inside an owned (include-expanded) AsciiDoc table
/// cell, whose directive never appears in the document source: it is resolved
/// against the owning cell's own source map when raised, then carried in this
/// form until an enclosing document-level cell can surface it (see
/// [`Parser::owned_cell_warnings`]).
#[derive(Clone, Debug)]
pub(crate) struct ResolvedWarning {
    /// The originating file and line where the directive appeared.
    pub(crate) origin: SourceLine,

    /// The type of warning, already carrying any owned data it needs (such as
    /// the missing include target).
    pub(crate) warning: WarningKind,
}

/// Tracks the callout numbers defined by verbatim blocks so that a callout list
/// can be validated against the callouts it annotates.
///
/// This mirrors the relevant behavior of Asciidoctor's `Callouts` catalog: each
/// verbatim block registers the callout numbers it defines into the current
/// list, and each callout list checks its items against that list (warning
/// about any item with no matching callout) before the list is closed.
#[derive(Clone, Debug, Default)]
struct CalloutCatalog {
    /// Callout numbers registered (in document order) since the last callout
    /// list was closed.
    current: Vec<u32>,
}

impl Default for Parser {
    fn default() -> Self {
        Self {
            // Starts empty: built-in defaults are resolved on the fly via the
            // shared table (see `attribute_value`), not copied in per parser.
            attribute_values: AttrMap::new(),
            attribute_contents: AttrMap::new(),
            baseline_attribute_values: AttrMap::new(),
            default_attribute_values: built_in_default_values(),
            renderer: Arc::new(HtmlInlineRenderer::new()),
            primary_file_name: None,
            render_config: Arc::new(RenderConfig {
                path_resolver: Arc::new(DefaultPathResolver::default()),
                image_file_handler: None,
                svg_file_handler: None,
            }),
            include_file_handler: None,
            docinfo_file_handler: None,
            catalog_assets: false,
            safe: SafeMode::default(),
            catalog: RefCell::new(Catalog::new()),
            last_section_number: SectionNumber::default(),
            last_appendix_section_number: SectionNumber::new_appendix(),
            last_part_number: 0,
            sectnumlevels: 3,
            topmost_section_type: SectionType::Normal,
            enclosing_special_section_numbered: None,
            enclosing_section_number: SectionNumber::default(),
            parsing_bibliography_section_body: false,
            in_delimited_block: false,
            in_bibliography_list_item: Cell::new(false),
            pending_block_title: None,
            title_freeze: TitleFreezeState::default(),
            counter_values: RefCell::new(AttrMap::new()),
            locked_counter_values: RefCell::new(HashMap::new()),
            locked_attribute_names: HashSet::new(),
            nested_document_depth: 0,
            owned_subsource_depth: 0,
            include_budget: SharedIncludeBudget::default(),
            block_nesting_depth: 0,
            block_nesting_limit: Self::DEFAULT_MAX_BLOCK_NESTING,
            attribute_expansion_limit: Cell::new(Some(DEFAULT_MAX_ATTRIBUTE_EXPANSION_SIZE)),
            attribute_expansion: Cell::new(AttributeExpansionBudget::default()),
            passthrough_nesting_depth: Cell::new(0),
            source_map: None,
            owned_cell_source_maps: vec![],
            owned_cell_warnings: RefCell::new(vec![]),
            callouts: RefCell::new(CalloutCatalog::default()),
            substitution_warnings: RefCell::new(vec![]),
            builder_diagnostics: RefCell::new(vec![]),
            reference_time: None,
            input_mtime: None,
            datetime_context: RefCell::new(None),
            document_title: None,
            document_id: None,
            enclosing_reftext: None,
            title_attribute: TitleAttribute::default(),
            enclosing_title: None,
            enclosing_parse_title: None,
            title_timing: TitleTiming::default(),
        }
    }
}

/// The document scope a `notitle`/`showtitle` assignment originated from, for
/// [`Parser::apply_title_visibility_linkage`]'s partner-lock check.
///
/// This mirrors the two document-side write-permission checks
/// ([`Parser::set_attribute_from_header`] and
/// [`Parser::set_attribute_from_body`]): which
/// [`ModificationContext`] values block a write depends on whether the write
/// is happening in the header or the body, since [`ApiOrHeader`] and
/// [`ApiOrDocumentBody`] each permit one scope and forbid the other.
///
/// [`ApiOrHeader`]: ModificationContext::ApiOrHeader
/// [`ApiOrDocumentBody`]: ModificationContext::ApiOrDocumentBody
#[derive(Clone, Copy)]
enum DocumentWriteScope {
    Header,
    Body,
}

impl Parser {
    /// The default value of [`max_block_nesting`](Self::max_block_nesting),
    /// mirroring the `max-block-nesting` built-in default (see
    /// [`built_in_attrs`](super::built_in_attrs)).
    pub(crate) const DEFAULT_MAX_BLOCK_NESTING: usize = 32;
    /// How many macro-enabled passthrough bodies may be built one inside
    /// another before the next is built without `macros`; see
    /// [`passthrough_nesting_depth`](Self::passthrough_nesting_depth).
    ///
    /// Real documents nest these a level or two at most. 32 matches the block
    /// cap's default and keeps the deepest chain of nested builds well inside
    /// even a small thread stack.
    pub(crate) const MAX_PASSTHROUGH_NESTING: usize = 32;

    /// Creates a new [`Parser`] with the default configuration.
    ///
    /// This is equivalent to [`Parser::default()`](Self::default) and is
    /// provided for discoverability. Configure the parser by chaining the
    /// `with_*` builder methods, then call [`parse()`](Self::parse).
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Parse a UTF-8 string as an AsciiDoc document.
    ///
    /// The [`Document`] data structure returned by this call owns its data: it
    /// retains a copy of the `source` string that was passed in, so it is not
    /// tied to the lifetime of that string and carries no lifetime parameter
    /// of its own.
    ///
    /// Nearly all of the data structures reachable from the [`Document`]
    /// borrow from it and have a `'src` lifetime to signal their dependency on
    /// the document's copy of the source.
    ///
    /// **IMPORTANT:** The AsciiDoc language documentation states that UTF-16
    /// encoding is allowed if a byte-order-mark (BOM) is present at the
    /// start of a file. This format is not directly supported by the
    /// `asciidoc-parser` crate. Any UTF-16 content must be re-encoded as
    /// UTF-8 prior to parsing.
    ///
    /// Document attribute values discovered during parsing are reported by the
    /// returned [`Document`] (see [`Document::attribute_value()`]), not by
    /// this `Parser`; see [Configuration, not document
    /// state](Self#configuration-not-document-state).
    ///
    /// # Reusing a `Parser` across documents
    ///
    /// A single `Parser` may be reused to parse many documents (in a loop, for
    /// example). Each parse begins from the `Parser`'s configured baseline —
    /// the attributes established through the builder API (e.g.
    /// [`with_intrinsic_attribute()`]) — with the document attributes
    /// discovered while parsing the *previous* document cleared.
    /// Header/body assignments (`:foo: bar`) therefore do not leak from one
    /// document into the next, so output does not depend on parse order.
    /// Reconfiguring the `Parser` with a builder method between parses updates
    /// that baseline for all subsequent parses.
    ///
    /// [`with_intrinsic_attribute()`]: Self::with_intrinsic_attribute
    ///
    /// # Warnings, not errors
    ///
    /// Any UTF-8 string is a valid AsciiDoc document, so this function does not
    /// return an [`Option`] or [`Result`] data type. There may be any number of
    /// character sequences that have ambiguous or potentially unintended
    /// meanings. For that reason, a caller is advised to review the warnings
    /// provided via the [`warnings()`] iterator.
    ///
    /// # Example
    ///
    /// ```
    /// use asciidoc_parser::{
    ///     Parser,
    ///     blocks::{FindBlocks, IsBlock},
    ///     document::InterpretedValue,
    ///     warnings::WarningKind,
    /// };
    ///
    /// let mut parser = Parser::default();
    /// let doc = parser.parse("= Release Notes\n:version: 1.2\n\nVersion {version} is out.\n");
    ///
    /// assert_eq!(doc.doctitle(), Some("Release Notes"));
    /// assert_eq!(
    ///     doc.attribute_value("version"),
    ///     InterpretedValue::Value("1.2".to_owned())
    /// );
    ///
    /// // The document's top-level blocks, each with its inline content
    /// // already rendered to HTML (attribute references included).
    /// let blocks: Vec<_> = doc.child_blocks().collect();
    /// assert_eq!(blocks.len(), 1);
    /// assert_eq!(blocks[0].resolved_context().as_ref(), "paragraph");
    /// assert_eq!(blocks[0].rendered_content(), Some("Version 1.2 is out."));
    ///
    /// // Problems are reported as warnings rather than as a parse failure.
    /// // (The same parser can be reused; each parse starts afresh.)
    /// let doc = parser.parse("====\nAn example block that is never closed.\n");
    /// let warnings: Vec<_> = doc.warnings().map(|w| &w.kind).collect();
    /// assert_eq!(warnings, [&WarningKind::UnterminatedDelimitedBlock]);
    /// ```
    ///
    /// [`warnings()`]: Document::warnings
    /// [`Document::attribute_value()`]: Document::attribute_value
    #[must_use]
    pub fn parse(&mut self, source: &str) -> Document {
        let mut document = self.parse_deferred(source);

        // Resolve cross-references against this document's own catalog. For
        // multi-document workflows, use `parse_deferred` and resolve later with
        // a caller-supplied resolver via `Document::resolve_references`.
        document.resolve_against_own_catalog(&*self.renderer);

        document
    }

    /// Parse a UTF-8 string as an AsciiDoc document, leaving cross-references
    /// unresolved.
    ///
    /// This behaves like [`parse()`], except it does not resolve
    /// cross-references (`<<id>>`, `xref:id[…]`). The returned [`Document`]
    /// carries its references in a deferred state; resolve them later with
    /// [`Document::resolve_references`].
    ///
    /// This is the entry point for multi-document workflows (e.g. Antora-style
    /// site generation): parse every document with this method, build a
    /// combined index from each document's [`catalog()`], then resolve each
    /// document against that index. This crate does not merge catalogs
    /// itself.
    ///
    /// [`parse()`]: Self::parse
    /// [`catalog()`]: Document::catalog
    #[must_use]
    pub fn parse_deferred(&mut self, source: &str) -> Document {
        // Restore the configured attribute baseline so a `Parser` reused across
        // documents does not carry one document's header/body assignments into
        // the next (which would make conditional-include, substitution, and
        // section-numbering behavior order-dependent). This must precede front-
        // matter handling and preprocessing below, both of which read document
        // attributes. See `baseline_attribute_values`.
        self.attribute_values = self.baseline_attribute_values.clone();
        self.apply_iconsdir_default();

        // The time-dependent document attributes (docdate, doctime,
        // docdatetime, docyear, and their local* siblings) are resolved
        // lazily from a reference instant captured the first time one
        // is read (see `resolve_datetime_attribute`). Reset that
        // capture so each parse sees a fresh "now"; a parse that never
        // references one does no datetime work.
        *self.datetime_context.borrow_mut() = None;
        self.document_title = None;
        self.document_id = None;
        self.enclosing_reftext = None;
        self.title_attribute = TitleAttribute::default();
        self.enclosing_title = None;
        self.enclosing_parse_title = None;
        self.title_timing = TitleTiming::default();

        // Strip a leading UTF-8 byte-order mark (U+FEFF), which is valid but
        // non-content in a UTF-8 document. Left in place it becomes the first
        // character of the first line and defeats header, front-matter, and
        // section recognition (e.g. a leading `= ` title), silently misparsing
        // the document. Asciidoctor strips it likewise. This is independent of
        // UTF-16 transcoding, which remains out of scope; it handles only the
        // UTF-8 encoding of the mark. This must precede front-matter handling
        // and preprocessing, both of which key off the first line.
        let source = source.strip_prefix('\u{feff}').unwrap_or(source);

        // Remove the trailing whitespace from every line, as Asciidoctor does
        // before it reads the document (`Helpers.prepare_source_string`), so
        // that trailing spaces or tabs never change how a line is parsed and
        // never reach the content of a verbatim block. Like the steps above,
        // this precedes front-matter handling and preprocessing. Line and
        // column numbers are unchanged; byte offsets are relative to the
        // normalized source, as they already are to the preprocessed one.
        let normalized_source = trim_trailing_whitespace_per_line(source);
        let source = &*normalized_source;

        // Drop leading YAML-style front matter (and record it in the
        // `front-matter` attribute) when `skip-front-matter` is set, before the
        // source reaches the preprocessor or header parser.
        let stripped_source = self.skip_front_matter(source);
        let source = stripped_source.as_deref().unwrap_or(source);

        // Start each parse with the whole include budget available.
        self.include_budget = SharedIncludeBudget::default();

        let (preprocessed_source, source_map, preprocessor_warnings, includes) =
            preprocess(source, self);

        // NOTE: `Document::parse` will transfer the catalog to itself at the
        // end of the parsing operation. Start each parse with a fresh
        // catalog.
        *self.catalog.borrow_mut() = Catalog::new();

        // Seed the fresh catalog with the files the preprocessor just expanded,
        // so an inter-document cross reference to an included file can resolve
        // to an internal anchor while the document is parsed. Replaying each
        // event lets the catalog resolve a file that was included both fully
        // and partially to a full include.
        {
            let mut catalog = self.catalog.borrow_mut();
            for (key, full) in includes {
                catalog.register_include(&key, full);
            }
        }

        // Start each parse with no attribute value's inline tree.
        self.attribute_contents.clear();

        // Start each parse with an empty callout catalog.
        *self.callouts.borrow_mut() = CalloutCatalog::default();

        // Start each parse with no pending substitution warnings.
        self.substitution_warnings.borrow_mut().clear();

        // Reset section numbering for each new document.
        self.last_section_number = SectionNumber::default();
        self.last_part_number = 0;

        // Start each parse with no block title carried over from a section
        // heading.
        self.pending_block_title = None;

        // Start each parse with no parse-time title-freeze state: a reused
        // `Parser` must not let one document's frozen or recomputable titles
        // (keyed by id, which a later document can easily reuse) leak into
        // the next. See `document::title_freeze`.
        self.title_freeze = TitleFreezeState::default();

        // Reset counter (and captioned-block) numbering for each new document.
        self.counter_values.borrow_mut().clear();
        self.locked_counter_values.borrow_mut().clear();

        // Start each parse at the outermost block-nesting level. The counter is
        // otherwise kept balanced by matched increment/decrement pairs, so this
        // only matters if a prior parse was abandoned mid-flight; it is reset
        // here (rather than in the recursive cell/blockquote paths) because
        // `parse_deferred` runs only for the top-level document.
        self.block_nesting_depth = 0;

        // Resolve the block-nesting cap once, now, so the guard on the hot
        // `parse_blocks_until` path is a plain integer compare. The attribute
        // is API-only and so cannot change mid-parse.
        self.block_nesting_limit = self.max_block_nesting();

        // Likewise the attribute-expansion limit, and start each parse with the
        // whole of it available. (The preprocessor above ran on a clone of the
        // parser, so nothing it substituted was charged here.)
        self.attribute_expansion_limit
            .set(self.max_attribute_expansion_size());
        self.attribute_expansion
            .set(AttributeExpansionBudget::default());

        Document::parse(
            &preprocessed_source,
            source_map,
            preprocessor_warnings,
            self,
        )
    }

    /// Applies a substitution group to a bare string, returning the substituted
    /// result.
    ///
    /// This runs the same inline substitution pipeline the parser uses for
    /// block and inline content, but over a caller-supplied fragment rather
    /// than a parsed block. It lets a downstream converter mirror
    /// Asciidoctor's per-string substitution helpers — `sub_replacements`,
    /// `sub_macros`, `apply_header_subs`, and friends — without
    /// reimplementing (or taking a dependency on) this crate's
    /// `regex`-based substitution logic.
    ///
    /// Pass any [`SubstitutionGroup`],
    /// including a [`Custom`](crate::content::SubstitutionGroup::Custom) group
    /// built from an explicit list of
    /// [`SubstitutionStep`](crate::content::SubstitutionStep)s, to select
    /// exactly which substitutions run. A single-step group is the way to apply
    /// one step (e.g. just character replacements) on its own.
    ///
    /// The parser's attributes are visible to the attribute-references step,
    /// so `{name}` references in `text` resolve against this parser's
    /// configured attributes: the built-in defaults plus whatever the builder
    /// API established (e.g. [`with_intrinsic_attribute()`]). To substitute
    /// against the attributes a parsed document defined (`:name: value` in its
    /// header or body), call [`Document::apply_substitutions`] on that
    /// document instead. What this method sees of the most recently parsed
    /// document's attributes is not part of its contract; see [Configuration,
    /// not document state](Self#configuration-not-document-state).
    ///
    /// # Example
    ///
    /// Mirror Asciidoctor's `sub_replacements` on a byline author name so
    /// `O'Brien` renders with a typographic apostrophe and `(C)` becomes the
    /// copyright sign:
    ///
    /// ```
    /// use asciidoc_parser::{
    ///     Parser,
    ///     content::{SubstitutionGroup, SubstitutionStep},
    /// };
    ///
    /// let parser = Parser::default();
    /// let replacements = SubstitutionGroup::Custom(vec![SubstitutionStep::CharacterReplacements]);
    ///
    /// assert_eq!(
    ///     parser.apply_substitutions("O'Brien (C)", &replacements),
    ///     "O&#8217;Brien &#169;"
    /// );
    /// ```
    ///
    /// [`with_intrinsic_attribute()`]: Self::with_intrinsic_attribute
    #[must_use]
    pub fn apply_substitutions(&self, text: &str, group: &SubstitutionGroup) -> String {
        // One call is one expansion: it reads `max-attribute-expansion-size`
        // as the parser's attributes now give it, and spends a budget of its
        // own, leaving the last parse's limit and budget as it found them.
        let limit = self
            .attribute_expansion_limit
            .replace(self.max_attribute_expansion_size());
        let budget = self
            .attribute_expansion
            .replace(AttributeExpansionBudget::default());

        let mut content = crate::content::Content::from_span(crate::Span::new(text));
        // Like Asciidoctor's `apply_subs`, this converts the text without
        // cataloging any inline anchor it holds.
        group.apply_without_ids(&mut content, self, None);

        self.attribute_expansion_limit.set(limit);
        self.attribute_expansion.set(budget);

        content.rendered_owned()
    }

    /// Applies a substitution group to a bare string as
    /// [`apply_substitutions`](Self::apply_substitutions) does, but with
    /// `attributes` (a parsed document's) in place of this parser's own.
    ///
    /// Everything else — the inline renderer, safe mode, path resolver and
    /// file handlers — comes from this parser's configuration. The work is done
    /// on a clone, so neither this parser's attributes nor anything a
    /// substitution records (a counter step, a warning) are touched.
    ///
    /// This backs [`Document::apply_substitutions`].
    pub(crate) fn apply_substitutions_with(
        &self,
        attributes: &ResolvedAttributes,
        text: &str,
        group: &SubstitutionGroup,
    ) -> String {
        let (attribute_values, counter_values) = attributes.tables();

        let mut parser = self.clone();
        parser.attribute_values = attribute_values.clone();
        *parser.counter_values.get_mut() = counter_values.clone();

        // A counter on a locked attribute runs on state of its own (see
        // `locked_counter_values`) that the document does not snapshot. Start
        // it empty, as a parse does, rather than from whatever this parser
        // last parsed, so a later parse cannot change this fragment's output.
        parser.locked_counter_values.get_mut().clear();

        // A time-dependent attribute (`{docdate}` and family) is read afresh
        // here, as `Document::attribute_value` reads it, rather than from the
        // instant this parser captured for whatever it last parsed.
        *parser.datetime_context.get_mut() = None;

        parser.apply_substitutions(text, group)
    }

    /// Drops leading YAML-style front matter from `source`, mirroring
    /// Asciidoctor's `Reader#skip_front_matter!`.
    ///
    /// Front matter is a block opened by a line of exactly `---` at the very
    /// start of the document and closed by a matching `---` line. Only this
    /// `---` fence (the YAML convention) is recognized — a `+++` TOML fence is
    /// not — and the captured content is stored verbatim, never parsed. It is
    /// only removed when the `skip-front-matter` attribute is set
    /// (typically via the API); otherwise `---` retains its ordinary
    /// meaning and this is a no-op. When a well-formed block is found, its
    /// content (the lines between the delimiters, joined by LF and with the
    /// delimiters excluded) is stored in the `front-matter` document
    /// attribute, and a rewritten copy of the source is returned in which
    /// every removed line — both delimiters and the content — is replaced
    /// by a blank line. Preserving the line *count* keeps every following
    /// line at its original line number, matching Asciidoctor (whose reader
    /// advances `lineno` past the skipped block); the leading blank lines
    /// are ignored by the header parser.
    ///
    /// Returns `None` (leaving the source untouched and setting no attribute)
    /// when `skip-front-matter` is not set, when the first line is not `---`,
    /// or when no closing `---` delimiter is found.
    fn skip_front_matter(&mut self, source: &str) -> Option<String> {
        if !self.is_attribute_set("skip-front-matter") {
            return None;
        }

        // Strip a line's trailing end-of-line sequence (LF or CRLF) so the
        // delimiter comparison and the captured content match Asciidoctor's
        // chomped lines.
        fn line_content(line: &str) -> &str {
            let line = line.strip_suffix('\n').unwrap_or(line);
            line.strip_suffix('\r').unwrap_or(line)
        }

        let mut lines = source.split_inclusive('\n');

        // Front matter must open on the very first line, which must be exactly
        // `---`.
        let first = lines.next()?;
        if line_content(first) != "---" {
            return None;
        }

        // Byte offset just past the region being consumed, and the number of
        // physical lines consumed (starting with the opening delimiter).
        let mut consumed_end = first.len();
        let mut consumed_lines = 1usize;

        let mut front_matter = String::new();
        let mut closed = false;

        for line in lines {
            consumed_end += line.len();
            consumed_lines += 1;

            if line_content(line) == "---" {
                closed = true;
                break;
            }

            if !front_matter.is_empty() {
                front_matter.push('\n');
            }

            front_matter.push_str(line_content(line));
        }

        // Without a closing delimiter the block is malformed; leave the source
        // (and attributes) untouched, matching Asciidoctor.
        if !closed {
            return None;
        }

        self.set_attribute_by_value_from_header("front-matter", &front_matter);

        // Replace the consumed region with one blank line per removed physical
        // line so the remaining content keeps its original line numbers.
        let mut rewritten = String::with_capacity(source.len());
        for _ in 0..consumed_lines {
            rewritten.push('\n');
        }

        rewritten.push_str(&source[consumed_end..]);

        Some(rewritten)
    }

    /// Retrieves the interpreted value of a [document attribute] as this
    /// parser is configured.
    ///
    /// The value reflects the built-in defaults and whatever the builder API
    /// established (e.g. [`with_intrinsic_attribute()`]). To read the
    /// attributes of a parsed document, including those it assigned in its
    /// header or body, use [`Document::attribute_value()`] on the document
    /// [`parse()`] returned: what this method reports after a parse for an
    /// attribute the document assigned is unspecified (see [Configuration, not
    /// document state](Self#configuration-not-document-state)).
    ///
    /// Each document holds a set of name-value pairs called document
    /// attributes. These attributes provide a means of configuring the AsciiDoc
    /// processor, declaring document metadata, and defining reusable content.
    /// This page introduces document attributes and answers some questions
    /// about the terminology used when referring to them.
    ///
    /// ## What are document attributes?
    ///
    /// Document attributes are effectively document-scoped variables for the
    /// AsciiDoc language. The AsciiDoc language defines a set of built-in
    /// attributes, and also allows the author (or extensions) to define
    /// additional document attributes, which may replace built-in attributes
    /// when permitted.
    ///
    /// Built-in attributes either provide access to read-only information about
    /// the document and its environment or allow the author to configure
    /// behavior of the AsciiDoc processor for a whole document or select
    /// regions. Built-in attributes are effectively unordered. User-defined
    /// attribute serve as a powerful text replacement tool. User-defined
    /// attributes are stored in the order in which they are defined.
    ///
    /// ## Borrowed and computed values
    ///
    /// The value is returned as a [`Cow`]: an attribute whose value is stored
    /// — the common case — is [borrowed](Cow::Borrowed) from the parser, so a
    /// lookup never copies it.
    /// A value the parser computes at read time is returned
    /// [owned](Cow::Owned): a counter's current value, a value-less built-in
    /// that reads as its default, `docdir` / `docfile` as masked under
    /// [`SafeMode::Server`], the derived `basebackend` / `filetype`, and the
    /// time-dependent `docdate` family.
    ///
    /// Either way the value dereferences to an [`InterpretedValue`], so
    /// [`as_str`](InterpretedValue::as_str) and
    /// [`is_set`](InterpretedValue::is_set) are available directly on the
    /// result; match on `&*value` to inspect the variant.
    ///
    /// [document attribute]: https://docs.asciidoctor.org/asciidoc/latest/attributes/document-attributes/
    /// [`with_intrinsic_attribute()`]: Self::with_intrinsic_attribute
    /// [`Document::attribute_value()`]: Document::attribute_value
    /// [`parse()`]: Self::parse
    pub fn attribute_value(&self, name: &str) -> Cow<'_, InterpretedValue> {
        // A counter's current value lives in the overlay and supersedes any
        // earlier value of the attribute of the same name (see
        // [`counter_values`](Self::counter_values)). The overlay sits behind a
        // `RefCell`, so its value cannot be lent out past this call and is
        // copied; counter values are short.
        if let Some(value) = self.counter_values.borrow().get(name) {
            return Cow::Owned(InterpretedValue::Value(value.clone()));
        }

        // Under `SafeMode::Server` or greater, `docdir` reads as empty and
        // `docfile` is relativized (its `docdir` prefix stripped), matching
        // Ruby Asciidoctor's document-init masking. Resolved here at read time
        // (like `max-attribute-value-size`) so the
        // API-provided values are never rewritten and builder-call order does
        // not matter (see [`masked_doc_path`]).
        //
        // [`masked_doc_path`]: crate::parser::safe_mode::masked_doc_path
        if self.safe >= SafeMode::Server
            && let Some(masked) = masked_doc_path(name, |n| self.raw_set_value(n))
        {
            return Cow::Owned(masked);
        }

        // `basebackend` / `filetype` are derived on the fly from the current
        // `backend` (see [`derived_backend_value`]) rather than stored; they
        // are read-only intrinsics, so no per-parser entry ever shadows
        // this.
        if let Some(value) = derived_backend_value(name, &self.attribute_values) {
            return Cow::Owned(value);
        }

        match self.effective_attribute(name) {
            Some(av) => {
                if let InterpretedValue::Set = av.value
                    && let Some(default) = self.default_attribute_values.get(name)
                {
                    Cow::Owned(InterpretedValue::Value(default.clone()))
                } else {
                    Cow::Borrowed(&av.value)
                }
            }

            // A time-dependent attribute is not materialized in either table;
            // it is resolved on demand from the captured reference instant.
            None => Cow::Owned(
                self.resolve_datetime_attribute(name)
                    .unwrap_or(InterpretedValue::Unset),
            ),
        }
    }

    /// Returns the value of `name` as a string, or `default` when the
    /// attribute is unset. A value-less (`Set`) attribute reads as empty.
    ///
    /// For an attribute that, as in Asciidoctor, is not predefined but has a
    /// default applied where it is used (`idprefix`, `idseparator`, ...).
    pub(crate) fn attribute_value_or(&self, name: &str, default: &str) -> String {
        match &*self.attribute_value(name) {
            InterpretedValue::Value(value) => value.clone(),
            InterpretedValue::Set => String::new(),
            InterpretedValue::Unset => default.to_owned(),
        }
    }

    /// Returns the value of `name` as it was given: unlike
    /// [`attribute_value`](Self::attribute_value), this doesn't replace an
    /// empty value with the attribute's registered default. A counter's value
    /// supersedes any other, as it does there.
    pub(crate) fn attribute_value_as_given(&self, name: &str) -> InterpretedValue {
        if let Some(value) = self.counter_values.borrow().get(name) {
            return InterpretedValue::Value(value.clone());
        }

        self.effective_attribute(name)
            .map_or(InterpretedValue::Unset, |av| av.value.clone())
    }

    /// Whether `name` is an attribute that was set with no value, even if
    /// [`attribute_value`](Self::attribute_value) then returns its registered
    /// default.
    fn is_attribute_given_empty(&self, name: &str) -> bool {
        self.attribute_value_as_given(name) == InterpretedValue::Set
    }

    /// Returns the raw stored string value of `name` if it currently resolves
    /// to a plain [`Value`](InterpretedValue::Value), *before* any
    /// safe-mode masking is applied. Returns `None` when the attribute is unset
    /// or resolves to a non-value form.
    ///
    /// This feeds [`masked_doc_path`], which must compute the `docfile`
    /// relativization from the *original* API-provided `docdir` rather than its
    /// masked (blanked) form.
    fn raw_set_value(&self, name: &str) -> Option<String> {
        match self.effective_attribute(name)?.value {
            InterpretedValue::Value(ref v) => Some(v.clone()),
            _ => None,
        }
    }

    /// Returns the effective attribute definition for `name`: a per-parser
    /// entry (an override or an explicit [unset] tombstone) shadows the
    /// shared built-in default, which in turn shadows an on-the-fly
    /// synthesized attribute (the active `backend-html5-doctype-*` and
    /// `safe-mode-*` flags). The synthesized attributes are never
    /// materialized in either table.
    ///
    /// This is the *raw* lookup used by the attribute writers to decide whether
    /// a name is locked against modification.
    ///
    /// [unset]: https://docs.asciidoctor.org/asciidoc/latest/attributes/unset-attributes/
    pub(crate) fn effective_attribute(&self, name: &str) -> Option<&AttributeValue> {
        if let Some(av) = self.attribute_values.get(name) {
            return Some(unset_reads_as_intrinsic(name, av));
        }

        // `max-attribute-value-size` carries its `4096` default under every
        // safe mode except Unsafe, so it is resolved as a mode-aware
        // synthesized attribute rather than a fixed built-in. It is consulted
        // here *after* the per-parser map so a caller-supplied value (always
        // API-only, hence always in that map) wins regardless of
        // builder-call order, and a `with_safe_mode` change
        // never rewrites it.
        if name == "max-attribute-value-size" {
            return Some(max_attribute_value_size_default(self.safe));
        }

        // `user-home` is the user's home directory below `SafeMode::Server` and
        // the masking `.` at `Server`/`Secure`, so it too is resolved as a
        // mode-aware synthesized attribute. Consulted here *after* the
        // per-parser map so a caller-supplied `user-home` (always API-only,
        // hence always in that map) wins regardless of builder-call order.
        if name == "user-home" {
            return Some(user_home_default(self.safe < SafeMode::Server));
        }
        if let Some(av) = built_in_attr(name) {
            return Some(av);
        }
        synthesized_attr(name, &self.attribute_values)
    }

    /// Returns the attribute definition that decides whether a document write
    /// (an attribute entry, or a `{counter:…}` / `{counter2:…}` directive —
    /// see [`attribute_is_locked`](Self::attribute_is_locked)) may change
    /// `name`: the
    /// [`effective_attribute`](Self::effective_attribute), or failing that
    /// the write lock on an inactive `safe-mode-*` flag (see
    /// [`inactive_safe_mode_flag_lock`]). That lock is kept out of
    /// `effective_attribute` so the attribute readers continue to see the
    /// inactive flags as absent.
    fn effective_attribute_for_write(&self, name: &str) -> Option<&AttributeValue> {
        // An unset character replacement attribute reads as its built-in value,
        // but it is the entry that unset it that carries any lock.
        self.attribute_values
            .get(name)
            .or_else(|| self.effective_attribute(name))
            .or_else(|| inactive_safe_mode_flag_lock(name, &self.attribute_values))
    }

    /// Returns `true` if the parser has a [document attribute] by this name.
    ///
    /// Like [`attribute_value()`](Self::attribute_value), this reflects the
    /// parser's configuration; for a parsed document's attributes use
    /// [`Document::has_attribute()`](Document::has_attribute).
    ///
    /// [document attribute]: https://docs.asciidoctor.org/asciidoc/latest/attributes/document-attributes/
    pub fn has_attribute(&self, name: &str) -> bool {
        if self.counter_values.borrow().contains_key(name) {
            return true;
        }

        // A derived `basebackend` / `filetype` is present only while `backend`
        // resolves to a non-empty value (see [`derived_backend_value`]).
        if derived_backend_value(name, &self.attribute_values).is_some() {
            return true;
        }
        self.effective_attribute(name).is_some() || self.resolve_datetime_attribute(name).is_some()
    }

    /// Returns `true` if the parser has a [document attribute] by this name
    /// which has been set (i.e. is present and not [unset]).
    ///
    /// Like [`attribute_value()`](Self::attribute_value), this reflects the
    /// parser's configuration; for a parsed document's attributes use
    /// [`Document::is_attribute_set()`](Document::is_attribute_set).
    ///
    /// A character replacement attribute (`sp`, `nbsp`, `amp`, …) always has a
    /// value, and so is always set here. In a document, `ifdef::sp[]` finds
    /// one only where the document or the API assigned it.
    ///
    /// [document attribute]: https://docs.asciidoctor.org/asciidoc/latest/attributes/document-attributes/
    /// [unset]: https://docs.asciidoctor.org/asciidoc/latest/attributes/unset-attributes/
    pub fn is_attribute_set(&self, name: &str) -> bool {
        // A counter always holds a concrete (set) value.
        if self.counter_values.borrow().contains_key(name) {
            return true;
        }

        // A derived `basebackend` / `filetype` holds a concrete (set) value
        // whenever it is present, i.e. while `backend` is non-empty (see
        // [`derived_backend_value`]).
        if derived_backend_value(name, &self.attribute_values).is_some() {
            return true;
        }

        self.effective_attribute(name)
            .map(|a| a.value != InterpretedValue::Unset)
            .unwrap_or_else(|| self.resolve_datetime_attribute(name).is_some())
    }

    /// Returns `true` if the attribute `name` is defined as far as a
    /// conditional directive (`ifdef`, `ifndef`) is concerned.
    ///
    /// This is [`is_attribute_set`](Self::is_attribute_set), except for a
    /// character replacement attribute (`sp`, `nbsp`, `amp`, …), which is
    /// defined only where the document or the API set it. As in Asciidoctor,
    /// one that nothing set has a value for a reference to it, but is not a
    /// document attribute.
    pub(crate) fn is_attribute_defined(&self, name: &str) -> bool {
        if is_character_replacement(name) {
            self.counter_values.borrow().contains_key(name)
                || self
                    .attribute_values
                    .get(name)
                    .is_some_and(|stored| stored.value != InterpretedValue::Unset)
        } else {
            self.is_attribute_set(name)
        }
    }

    /// Returns the current `leveloffset` document attribute as a signed
    /// integer.
    ///
    /// The `leveloffset` attribute shifts the effective level of every section
    /// heading in scope (see the include directive's `leveloffset` option and
    /// the `:leveloffset:` attribute entry). Relative assignments (`+N` / `-N`)
    /// are resolved to an absolute value when the attribute is set (see
    /// [`resolve_leveloffset_assignment`](Self::resolve_leveloffset_assignment)).
    ///
    /// The value is read as Asciidoctor reads it, with Ruby's `String#to_i`
    /// (see [`leveloffset_to_i32`]): `1abc` is an offset of `1`, and a value
    /// with no leading integer, an empty value, or an unset attribute is an
    /// offset of `0`.
    pub(crate) fn level_offset(&self) -> i32 {
        match &*self.attribute_value("leveloffset") {
            InterpretedValue::Value(v) => leveloffset_to_i32(v),
            _ => 0,
        }
    }

    /// Resolves the maximum block-nesting depth in effect from the
    /// `max-block-nesting` attribute (default
    /// [`DEFAULT_MAX_BLOCK_NESTING`](Self::DEFAULT_MAX_BLOCK_NESTING)). See
    /// [`block_nesting_depth`](Self::block_nesting_depth).
    ///
    /// This walks the document-attribute machinery, so it is resolved once per
    /// parse into [`block_nesting_limit`](Self::block_nesting_limit) rather
    /// than consulted on the hot [`parse_blocks_until`] path; use
    /// [`block_nesting_limit_reached`](Self::block_nesting_limit_reached)
    /// there.
    ///
    /// The attribute is API-only, so a hostile document cannot raise its own
    /// limit. The value is coerced as Ruby's `String#to_i` would (matching how
    /// `max-include-depth` is read): a non-positive result yields `0` — which
    /// permits only the outermost, document-level block scope — while a
    /// positive value too large for `usize` saturates rather than wrapping to
    /// the "disabled" sentinel.
    ///
    /// [`parse_blocks_until`]: crate::blocks::parse_utils::parse_blocks_until
    pub(crate) fn max_block_nesting(&self) -> usize {
        match &*self.attribute_value("max-block-nesting") {
            InterpretedValue::Value(value) => {
                let depth = super::preprocessor::ruby_to_i(value);
                if depth <= 0 {
                    0
                } else {
                    usize::try_from(depth).unwrap_or(usize::MAX)
                }
            }

            // An explicit empty `Set` coerces to 0; an explicit unset falls
            // back to the built-in default.
            InterpretedValue::Set => 0,
            InterpretedValue::Unset => Self::DEFAULT_MAX_BLOCK_NESTING,
        }
    }

    /// Resolves the attribute-expansion limit in effect from the
    /// `max-attribute-expansion-size` attribute (default 64 MiB), or `None`
    /// when the attribute is unset, which removes the limit. See
    /// [`charge_attribute_expansion`](Self::charge_attribute_expansion).
    ///
    /// The value is coerced as Ruby's `String#to_i` would, matching how the
    /// include budget attributes are read: a non-positive value (or an empty
    /// `Set`) permits no expansion at all, and a value too large for `usize`
    /// saturates.
    fn max_attribute_expansion_size(&self) -> Option<usize> {
        match &*self.attribute_value("max-attribute-expansion-size") {
            InterpretedValue::Value(value) => Some(
                usize::try_from(super::preprocessor::ruby_to_i(value).max(0)).unwrap_or(usize::MAX),
            ),
            InterpretedValue::Set => Some(0),
            InterpretedValue::Unset => None,
        }
    }

    /// Charges a resolved attribute reference's `bytes` against this parse's
    /// attribute-expansion budget (`max-attribute-expansion-size`), answering
    /// whether the caller may splice the value in.
    ///
    /// Every substitution step that splices a resolved attribute value calls
    /// this once per reference, just before it splices, so the budget counts
    /// the bytes attribute references actually add to the document. A
    /// [`Refuse`](ExpansionCharge::Refuse) leaves the reference as literal
    /// text; the one that carries a warning is the first refusal, which the
    /// caller records through whichever warning channel it uses for its other
    /// diagnostics. Counter directives are not charged: their values are
    /// short numbers or letters, never an attribute's text.
    pub(crate) fn charge_attribute_expansion(&self, bytes: usize) -> ExpansionCharge {
        let mut budget = self.attribute_expansion.get();
        let charge = budget.charge(self.attribute_expansion_limit.get(), bytes);
        self.attribute_expansion.set(budget);
        charge
    }

    /// The attribute-expansion limit resolved for this parse, if any.
    pub(crate) fn attribute_expansion_limit(&self) -> Option<usize> {
        self.attribute_expansion_limit.get()
    }

    /// Whether this parse has refused any attribute reference for want of
    /// expansion budget — see
    /// [`charge_attribute_expansion`](Self::charge_attribute_expansion).
    pub(crate) fn attribute_expansion_exhausted(&self) -> bool {
        self.attribute_expansion.get().is_exhausted()
    }

    /// Reports whether descending into another nested block scope would exceed
    /// the block-nesting limit, so the caller must stop nesting and truncate
    /// instead. See [`block_nesting_depth`](Self::block_nesting_depth).
    ///
    /// This compares against the per-parse cached
    /// [`block_nesting_limit`](Self::block_nesting_limit), so it stays cheap on
    /// the hot [`parse_blocks_until`] path.
    ///
    /// [`parse_blocks_until`]: crate::blocks::parse_utils::parse_blocks_until
    pub(crate) fn block_nesting_limit_reached(&self) -> bool {
        self.block_nesting_depth > self.block_nesting_limit
    }

    /// Records a [`MaxBlockNestingExceeded`] warning anchored at `source`,
    /// reporting the [`max_block_nesting`](Self::max_block_nesting) limit in
    /// effect.
    ///
    /// [`MaxBlockNestingExceeded`]:
    /// crate::warnings::WarningKind::MaxBlockNestingExceeded
    pub(crate) fn warn_block_nesting_exceeded<'src>(
        &self,
        source: Span<'src>,
        warnings: &mut Vec<Warning<'src>>,
    ) {
        warnings.push(Warning::new(
            source,
            WarningKind::MaxBlockNestingExceeded {
                limit: self.block_nesting_limit,
            },
        ));
    }

    /// Returns the effective `max-attribute-value-size`: the byte limit applied
    /// to a resolved attribute-entry value, or `None` when no limit is in
    /// force.
    ///
    /// The value is coerced as Ruby's `String#to_i` would (matching
    /// Asciidoctor); a non-positive result — including an explicit unset or `0`
    /// — disables the limit. The `4096` default exists under every safe mode
    /// except `SafeMode::Unsafe` (see
    /// [`effective_attribute`](Self::effective_attribute)), so under `Unsafe`
    /// this resolves to `None` unless the caller sets an explicit positive
    /// value.
    fn max_attribute_value_size(&self) -> Option<usize> {
        match &*self.attribute_value("max-attribute-value-size") {
            InterpretedValue::Value(value) => {
                let size = super::preprocessor::ruby_to_i(value);
                (size > 0).then(|| usize::try_from(size).unwrap_or(usize::MAX))
            }
            _ => None,
        }
    }

    /// Applies the [`max-attribute-value-size`](Self::max_attribute_value_size)
    /// limit to a freshly resolved attribute-entry `value`, truncating it (on a
    /// character boundary, so a multibyte character is never split) when it
    /// exceeds the limit. Values that already fit, and non-`Value` variants,
    /// are returned unchanged.
    fn limit_attribute_value_size(&self, value: InterpretedValue) -> InterpretedValue {
        let Some(max) = self.max_attribute_value_size() else {
            return value;
        };

        let InterpretedValue::Value(text) = value else {
            return value;
        };

        if text.len() <= max {
            return InterpretedValue::Value(text);
        }

        // Back up to the nearest character boundary at or below `max` so a
        // multibyte character straddling the limit is dropped whole rather than
        // split (which would otherwise yield invalid UTF-8).
        let mut end = max;
        while end > 0 && !text.is_char_boundary(end) {
            end -= 1;
        }

        let mut text = text;
        text.truncate(end);
        InterpretedValue::Value(text)
    }

    /// Resolves the `leveloffset` assignment `attr` makes, whose value (as
    /// accepted for storage) is `value`, converting a relative form (`+N` /
    /// `-N`) into the absolute value it produces given the `leveloffset`
    /// currently in effect. An absolute value is returned unchanged.
    ///
    /// This mirrors Asciidoctor, where a relative `leveloffset` accumulates on
    /// top of the offset already in effect. That accumulation is what lets the
    /// offsets of nested includes compose: each `include::[leveloffset=+1]`
    /// (and its `:leveloffset: +1` wrapper) shifts headings one level further
    /// down relative to wherever the surrounding content already sits.
    ///
    /// Whether the assignment is relative, and by how much, is decided by the
    /// entry's value as written, not by `value`, which has been through the
    /// header substitutions (see [`Attribute::relative_leveloffset`]). So
    /// `{sp}+1` is the absolute value ` +1`, and `+{one}` adds `0`. As in
    /// Asciidoctor, the delta is whatever follows the sign, read with Ruby's
    /// `String#to_i`: `+1abc` adds `1`, `+x` adds `0`, and `+-1` subtracts
    /// `1`.
    fn resolve_leveloffset_assignment(
        &self,
        attr: &Attribute<'_>,
        value: InterpretedValue,
    ) -> InterpretedValue {
        let Some(delta) = attr.relative_leveloffset() else {
            return value;
        };

        // The running offset is a valid `i32`, so widening it to `i64` leaves
        // room for any `i32`-sized delta (including `-2147483648`); the
        // saturating arithmetic guards the (already absurd) case of a delta
        // near `i64::MIN/MAX`, and the result is clamped back into the `i32`
        // the attribute stores. This keeps a pathological offset from
        // overflowing — which would panic in debug builds and wrap in release
        // builds — rather than imposing a real bound the syntax does not
        // otherwise impose.
        let current = i64::from(self.level_offset());
        InterpretedValue::Value(saturate_to_i32(current.saturating_add(delta)).to_string())
    }

    /// Resolves a `leveloffset` assignment (see
    /// [`resolve_leveloffset_assignment`](Self::resolve_leveloffset_assignment))
    /// and, if the resulting absolute offset is so large or small that *every*
    /// heading would be shifted outside the supported 1..=5 section-level
    /// range, records a [`LeveloffsetExcludesAllHeadingLevels`] warning
    /// against `attr`'s span.
    ///
    /// [`LeveloffsetExcludesAllHeadingLevels`]:
    /// crate::warnings::WarningKind::LeveloffsetExcludesAllHeadingLevels
    fn resolve_leveloffset_and_warn<'src>(
        &self,
        attr: &Attribute<'src>,
        value: InterpretedValue,
        warnings: &mut Vec<Warning<'src>>,
    ) -> InterpretedValue {
        let value = self.resolve_leveloffset_assignment(attr, value);

        // Read the value as `level_offset` will, so the warning reports the
        // offset that headings actually receive.
        if let InterpretedValue::Value(ref v) = value
            && let offset = leveloffset_to_i32(v)
            && !leveloffset_admits_any_heading(offset)
        {
            warnings.push(Warning::new(
                attr.span(),
                WarningKind::LeveloffsetExcludesAllHeadingLevels { offset },
            ));
        }

        value
    }

    /// Takes a [`RenderContext`] from this parser's current state — the
    /// document state a renderer is handed while it renders.
    ///
    /// Rendering reads *document* state (an `imagesdir`, whether `icons` is
    /// set, the safe mode) as well as the element's own attribute list, and a
    /// parser's document attributes are mutable parse state: what a renderer
    /// reads depends on **when** it runs. A context is a snapshot, so it keeps
    /// answering as this parser would have answered now, however the parse
    /// moves on afterwards.
    ///
    /// Taking one costs a handful of reference-count bumps and no allocation,
    /// so a caller that needs one per rendered element takes one per rendered
    /// element, which is what the substitution steps do.
    ///
    /// This is the **only** way a context is built, in or out of the crate:
    /// [`RenderContext`]'s own constructor is not reachable from outside
    /// [`parser`](crate::parser), and this is crate-private. A consumer
    /// receives a context (as an [`InlineRenderer`], a
    /// [`PathResolver`], an [`ImageFileHandler`], or a [`SvgFileHandler`])
    /// rather than constructing one. If a downstream need to construct one
    /// appears — unit-testing a handler implementation is the likely one —
    /// this is what would be made public.
    ///
    /// [`InlineRenderer`]: crate::parser::InlineRenderer
    pub(crate) fn render_context(&self) -> RenderContext {
        RenderContext::new(self)
    }

    /// Takes the [`RenderSnapshot`] a content retains so it can be rendered
    /// again **later than its parse**, without this parser.
    ///
    /// It pairs the two halves a later render needs:
    ///
    /// - the document attributes as they stand **now**. They are
    ///   order-dependent (a `:imagesdir:` line rebinds them for everything
    ///   after it), so they must be the ones in effect where the content was
    ///   written, and are therefore taken at that point;
    /// - this parser's [`RenderConfig`] (path resolver and file handlers),
    ///   shared by [`Arc`]. It cannot change mid-parse, so every snapshot taken
    ///   from one parse points at the same bundle.
    ///
    /// Retaining the configuration is what lets `Content::render_with` and
    /// [`Document::resolve_references`] run without a parser, so a document
    /// can be resolved and rendered on any thread.
    ///
    /// [`Document::resolve_references`]: crate::Document::resolve_references
    pub(crate) fn render_snapshot(&self) -> RenderSnapshot {
        RenderSnapshot::new(self.snapshot_attributes(), Arc::clone(&self.render_config))
    }

    /// Returns the reference instant this parse has already captured for its
    /// time-dependent attributes, or `None` if nothing has read one yet.
    ///
    /// A [`RenderContext`] takes this so a renderer or handler reading
    /// `{docdate}` sees the same instant the content around it was rendered
    /// with — see
    /// [`ResolvedAttributes::freeze_datetime`]. It deliberately does **not**
    /// force the capture: `None` here means nothing has been rendered from one
    /// of these attributes, so there is nothing to be inconsistent with, and
    /// forcing it would put a clock read and an allocation on every rendered
    /// element.
    pub(crate) fn captured_datetime_context(&self) -> Option<DatetimeContext> {
        self.datetime_context.borrow().clone()
    }

    /// Captures the parser's fully-resolved document-attribute state so it can
    /// outlive the parser — for example, retained on a [`Document`] to answer
    /// [`attribute_value`]/[`has_attribute`]/[`is_attribute_set`] without a
    /// parser in hand (the embed path a renderer uses for `convert_document`).
    ///
    /// This shares the parser's attribute tables (persistent [`AttrMap`]s, and
    /// an [`Arc`] for the defaults) rather than copying them, so it is cheap to
    /// take on every parse (the large built-in table is never deep-cloned). The
    /// time-dependent attributes are not materialized; the snapshot carries the
    /// reference-time configuration so it can resolve them on demand exactly as
    /// the parser does. See [`ResolvedAttributes`].
    ///
    /// [`Document`]: crate::Document
    /// [`attribute_value`]: Self::attribute_value
    /// [`has_attribute`]: Self::has_attribute
    /// [`is_attribute_set`]: Self::is_attribute_set
    pub(crate) fn snapshot_attributes(&self) -> ResolvedAttributes {
        ResolvedAttributes::new(
            self.attribute_values.clone(),
            Arc::clone(&self.default_attribute_values),
            self.counter_values.borrow().clone(),
            self.safe,
            self.reference_time.clone(),
            self.input_mtime.clone(),
        )
    }

    /// Resolves whether a document title should be displayed, from the
    /// `showtitle`/`notitle` attribute pair (which are complements).
    ///
    /// A *set* `showtitle` always takes precedence and shows the title. A
    /// merely-*present-but-unset* `showtitle` (e.g. a hard API unset, an
    /// `ApiOnly` lock to [`Unset`](InterpretedValue::Unset)) only decides the
    /// outcome — hiding the title — when `notitle` is absent; it does not by
    /// itself mean "hide the title" the way an explicit `notitle` entry does,
    /// so a present `notitle` still gets to decide in that case. Otherwise
    /// `notitle`, if present, hides the title when set. When neither
    /// attribute is present, `default_shown` decides — a standalone document
    /// shows its title, while embedded output does not. A nested AsciiDoc
    /// table cell is embedded output, so it passes `default_shown = false`.
    ///
    /// Callers outside the crate use
    /// [`Document::show_title`](crate::Document::show_title), which applies the
    /// same precedence to the document's attributes after parsing.
    pub(crate) fn resolve_show_title(&self, default_shown: bool) -> bool {
        if self.is_attribute_set("showtitle") {
            true
        } else if self.has_attribute("notitle") {
            !self.is_attribute_set("notitle")
        } else if self.has_attribute("showtitle") {
            false
        } else {
            default_shown
        }
    }

    /// Applies the `notitle` ⇔ `showtitle` inverse-toggle linkage
    /// (Asciidoctor asciidoctor/asciidoctor#3804).
    ///
    /// `notitle` and `showtitle` are two spellings of a single "show the
    /// document title" switch, wired as opposites: assigning either attribute
    /// updates the other so the resolved document reflects one consistent
    /// toggle. This yields last-assignment-wins semantics for free, since each
    /// assignment rewrites the partner left by the previous one.
    ///
    /// `attr_name` is the attribute just assigned and `value` its stored value;
    /// the call is a no-op for any other name. Turning the toggle *off* (an
    /// explicit [unset], e.g. `:!notitle:`) turns the partner *on* — it is
    /// stored [set] with the same `modification_context` and
    /// `silent_when_locked` flag as the triggering assignment, *except* that a
    /// hard API unset (`ApiOnly`) always plants an unlocked
    /// ([`Anywhere`](ModificationContext::Anywhere)) partner instead (see the
    /// note on the `Unset` branch below; issue #1148). Turning the toggle
    /// *on* (an empty `Set` or an explicit value, e.g. `:notitle:`)
    /// *removes* the partner entirely.
    ///
    /// The partner is removed — rather than left as an explicit unset
    /// tombstone — to mirror Asciidoctor's attribute-hash semantics, where an
    /// "off" attribute is simply absent. That keeps every observer consistent:
    /// `has_attribute`, `ifdef`/`ifndef`, and `{partner}` reference
    /// substitution all see the same absence Asciidoctor does (so, e.g., a
    /// `{showtitle}` reference stays literal after `:notitle:` rather than
    /// silently resolving to an empty string).
    ///
    /// `write_scope` distinguishes a document-originated assignment (a header
    /// or body attribute entry) from an API-originated one: when `Some`, the
    /// partner is left untouched if its current [`ModificationContext`]
    /// forbids a write from that scope (the same rule
    /// [`set_attribute_from_header`](Self::set_attribute_from_header) and
    /// [`set_attribute_from_body`](Self::set_attribute_from_body) apply to
    /// the attribute being assigned directly), so a document entry cannot use
    /// the linkage as a back door around an API- or header/body-scoped lock
    /// on the *other* spelling. An API call always passes `None`, since a
    /// later API call is always permitted to override an earlier one
    /// (matching the "last call wins" contract of
    /// [`with_intrinsic_attribute()`](Self::with_intrinsic_attribute) and
    /// its siblings), including the partner it set.
    ///
    /// Returns whether the caller should proceed with storing `attr_name`'s
    /// own direct assignment. This is `false` only for a document-originated
    /// `notitle` entry whose partner `showtitle` is locked against the write
    /// *and currently resolves to [`Set`](InterpretedValue::Set): a `Set`
    /// `showtitle` takes precedence when resolving title visibility (see
    /// [`resolve_show_title`](Self::resolve_show_title)), so it must veto the
    /// conflicting `notitle` entry outright, not merely skip the
    /// partner-sync side effect — otherwise a direct probe of `notitle`
    /// (e.g. `ifdef::notitle[]`) would see the raw, rejected document value
    /// instead of staying consistent with the lock. A locked `showtitle`
    /// that is merely [`Unset`](InterpretedValue::Unset) (a hard API unset)
    /// does *not* veto the `notitle` entry: hard-unsetting `showtitle` only
    /// prevents the document from turning it on, it does not by itself mean
    /// "hide the title", so `notitle`'s own (unlocked) entry still applies
    /// normally (see [`resolve_show_title`](Self::resolve_show_title)'s
    /// matching precedence rule). The reverse does not hold: a locked
    /// `notitle` never vetoes a `showtitle` entry, since `showtitle`'s own
    /// precedence already decides the resolved visibility regardless of
    /// `notitle`'s raw value.
    ///
    /// [set]: https://docs.asciidoctor.org/asciidoc/latest/attributes/set-attributes/
    /// [unset]: https://docs.asciidoctor.org/asciidoc/latest/attributes/unset-attributes/
    fn apply_title_visibility_linkage(
        &mut self,
        attr_name: &str,
        value: &InterpretedValue,
        modification_context: ModificationContext,
        silent_when_locked: bool,
        write_scope: Option<DocumentWriteScope>,
    ) -> bool {
        let partner = match attr_name {
            "notitle" => "showtitle",
            "showtitle" => "notitle",
            _ => return true,
        };

        if let Some(scope) = write_scope
            && self.partner_write_is_locked(partner, scope)
        {
            // Only a partner locked to `Set` takes precedence over (and so
            // vetoes) a conflicting `notitle` entry; a partner that is merely
            // locked `Unset` (a hard API unset) is not decisive on its own,
            // so the direct write proceeds normally instead.
            let partner_forces_show = attr_name == "notitle"
                && matches!(
                    self.effective_attribute(partner).map(|a| &a.value),
                    Some(InterpretedValue::Set)
                );
            return !partner_forces_show;
        }

        // Either way the partner supersedes (and resets) any counter of the
        // same name, mirroring a direct assignment.
        self.reset_counter(partner);

        if let InterpretedValue::Unset = value {
            // The toggle is off, so the partner turns on. This mirroring
            // must run even for a hard API unset (`ApiOnly`): a consumer may
            // read either half of the pair directly instead of resolving the
            // toggle itself (as `resolve_show_title` does), and with no
            // competing document entry at all, that raw read is the only
            // signal it has (issue #1148) — skipping the plant left it
            // seeing neither attribute change.
            //
            // But the planted value must not itself become a *lock*:
            // hard-unsetting `showtitle` (or `notitle`) only prevents the
            // document from turning that one attribute on, it is not itself
            // a request to force-hide (or force-show) that a later,
            // unlocked document entry for the partner cannot override (issue
            // #1143). So when the triggering write is `ApiOnly`, the plant
            // always uses an unlocked
            // ([`Anywhere`](ModificationContext::Anywhere)) context
            // instead of mirroring the trigger's own `ApiOnly`
            // context — letting a later document entry for the partner
            // resolve normally, exactly as if the API call had never
            // touched it.
            let partner_modification_context =
                if modification_context == ModificationContext::ApiOnly {
                    ModificationContext::Anywhere
                } else {
                    modification_context
                };

            self.attribute_values.insert(
                partner.to_string(),
                AttributeValue {
                    modification_context: partner_modification_context,
                    silent_when_locked,
                    value: InterpretedValue::Set,
                },
            );
        } else if self.attribute_values.contains_key(partner) {
            // The toggle is on, so the partner turns off — and, matching
            // Asciidoctor, "off" means absent. (Guarded so the common case of
            // no prior partner entry does not clone the shared map.)
            self.attribute_values.remove(partner);
        }

        true
    }

    /// Forces the `doctype` attribute to `value`.
    ///
    /// Used when a nested AsciiDoc table cell resets its doctype to the default
    /// (a cell does not inherit the parent's doctype). The value stays
    /// modifiable from the document body so the cell may still set its own
    /// doctype.
    ///
    /// The derived `backend-html5-doctype-{doctype}` attribute needs no
    /// explicit refresh: it is synthesized on the fly for whatever
    /// `doctype` currently resolves to (see
    /// [`attribute_value`](Self::attribute_value)).
    pub(crate) fn force_doctype(&mut self, value: &str) {
        self.attribute_values.insert(
            "doctype".to_string(),
            AttributeValue {
                modification_context: ModificationContext::ApiOrDocumentBody,
                silent_when_locked: false,
                value: InterpretedValue::Value(value.to_string()),
            },
        );
    }

    /// Records the current [`attribute_values`](Self::attribute_values) as the
    /// configured baseline restored at the start of each parse.
    ///
    /// Called at the end of every attribute-configuring builder method, once
    /// all of that call's effects (including any
    /// [title-visibility](Self::apply_title_visibility_linkage) partner or
    /// safe-mode attributes) have been applied. The snapshot is an `O(1)`
    /// [`AttrMap`] clone, so it captures exactly the post-call state and stays
    /// cheap; see [`baseline_attribute_values`](Self::baseline_attribute_values).
    fn capture_attribute_baseline(&mut self) {
        self.baseline_attribute_values = self.attribute_values.clone();
    }

    /// Sets the value of an [intrinsic attribute].
    ///
    /// Intrinsic attributes are set automatically by the processor. These
    /// attributes provide information about the document being processed (e.g.,
    /// `docfile`), the security mode under which the processor is running
    /// (e.g., `safe-mode-name`), and information about the user’s environment
    /// (e.g., `user-home`).
    ///
    /// `options` is usually just a [`ModificationContext`], which establishes
    /// whether the value can be subsequently modified by the document header
    /// and/or in the document body. Pass an [`IntrinsicAttributeOptions`] to
    /// adjust further behavior, such as dropping a disallowed document
    /// assignment [silently](IntrinsicAttributeOptions::silent_when_locked)
    /// instead of recording an `AttributeValueIsLocked` warning.
    ///
    /// A single trailing `@` on `value` is AsciiDoc's *soft-set* modifier: it
    /// is stripped from the stored value and marks the attribute as
    /// overridable by a document `:name:` entry (i.e. the effective
    /// [`modification_context`](ModificationContext) becomes
    /// [`Anywhere`](ModificationContext::Anywhere), regardless of the value
    /// passed). To store a value that genuinely ends in `@`, set it from the
    /// document body instead, where the trailing `@` is literal.
    ///
    /// Subsequent calls to this function or [`with_intrinsic_attribute_bool()`]
    /// are always permitted. The last such call for any given attribute name
    /// takes precedence.
    ///
    /// [intrinsic attribute]: https://docs.asciidoctor.org/asciidoc/latest/attributes/document-attributes-ref/#intrinsic-attributes
    ///
    /// [`with_intrinsic_attribute_bool()`]: Self::with_intrinsic_attribute_bool
    #[must_use]
    pub fn with_intrinsic_attribute<N: AsRef<str>, V: AsRef<str>>(
        self,
        name: N,
        value: V,
        options: impl Into<IntrinsicAttributeOptions>,
    ) -> Self {
        let options = options.into();

        let (value, modification_context) =
            apply_soft_set_modifier(value.as_ref(), options.modification_context);

        self.set_intrinsic_attribute(
            name.as_ref(),
            InterpretedValue::Value(value),
            IntrinsicAttributeOptions {
                modification_context,
                ..options
            },
        )
    }

    /// Stores an intrinsic attribute's already-interpreted value. Shared by
    /// [`with_intrinsic_attribute()`](Self::with_intrinsic_attribute) and
    /// [`with_intrinsic_attribute_bool()`](Self::with_intrinsic_attribute_bool).
    fn set_intrinsic_attribute(
        mut self,
        name: &str,
        value: InterpretedValue,
        options: IntrinsicAttributeOptions,
    ) -> Self {
        let IntrinsicAttributeOptions {
            modification_context,
            silent_when_locked,
        } = options;

        let name = alias_attr_name(name.to_lowercase());
        let attribute_value = AttributeValue {
            modification_context,
            silent_when_locked,
            value: value.clone(),
        };

        self.attribute_values.insert(name.clone(), attribute_value);

        self.apply_title_visibility_linkage(
            &name,
            &value,
            modification_context,
            silent_when_locked,
            None,
        );

        self.capture_attribute_baseline();

        self
    }

    /// Register a referenceable element (anchor, section, bibliography entry)
    /// in the document catalog.
    ///
    /// This takes `&self` (rather than `&mut self`) so that it can be called
    /// from inline-substitution code paths that only hold a shared reference to
    /// the parser, such as a regex [`Replacer`](regex::Replacer).
    pub(crate) fn register_ref(
        &self,
        id: &str,
        reftext: Option<&str>,
        ref_type: RefType,
    ) -> Result<(), DuplicateIdError> {
        self.catalog
            .borrow_mut()
            .register_ref(id, reftext, ref_type)
    }

    /// Attaches an [`XrefSignifier`] to an
    /// already-registered catalog element, so a cross-reference to it can build
    /// `full`/`short` [`xrefstyle`](crate::parser::XrefStyle) text.
    ///
    /// Takes `&self` for the same reason as
    /// [`register_ref`](Self::register_ref).
    pub(crate) fn set_ref_signifier(&self, id: &str, signifier: XrefSignifier) {
        self.catalog.borrow_mut().set_signifier(id, signifier);
    }

    /// Records that a just-registered element's reference text is its title,
    /// whose cross-references the document-order title pass will resolve —
    /// see [`Catalog::set_title_reftext`].
    ///
    /// Takes `&self` for the same reason as
    /// [`register_ref`](Self::register_ref).
    pub(crate) fn set_ref_title_reftext(&self, id: &str, title: Span<'_>) {
        self.catalog.borrow_mut().set_title_reftext(id, title);
    }

    /// Records that `id` was generated from the title it stands for; see
    /// [`Catalog::set_title_converted`].
    pub(crate) fn set_ref_title_converted(&self, id: &str, title: Span<'_>) {
        self.catalog.borrow_mut().set_title_converted(id, title);
    }

    /// Overwrites an already-registered element's reference text — see
    /// [`Catalog::set_reftext`].
    ///
    /// Takes `&self` for the same reason as
    /// [`register_ref`](Self::register_ref).
    pub(crate) fn set_ref_reftext(&self, id: &str, reftext: String) {
        self.catalog.borrow_mut().set_reftext(id, reftext);
    }

    /// Hands over the titles frozen during this parse — those whose reference
    /// text was demanded, and so permanently fixed, before the parse was over —
    /// to the [`Document`] the parse produced. See `document::title_freeze`
    /// (issue #1110).
    ///
    /// Like [`take_catalog`](Self::take_catalog), this moves per-document
    /// state off the parser, so resolving the document later does not depend
    /// on which parser (or which clone of it) the caller supplies.
    pub(crate) fn take_frozen_titles(&mut self) -> FrozenTitles {
        self.title_freeze.take_frozen()
    }

    /// Returns the parser's parse-time, demand-driven title state — see
    /// `document::title_freeze` (issue #1110).
    pub(crate) fn title_freeze_state(&self) -> &TitleFreezeState {
        &self.title_freeze
    }

    /// Returns a mutable borrow of the parser's parse-time, demand-driven
    /// title state — see `document::title_freeze` (issue #1110).
    pub(crate) fn title_freeze_state_mut(&mut self) -> &mut TitleFreezeState {
        &mut self.title_freeze
    }

    /// Records a referenced image in the document catalog when
    /// [`catalog_assets`](Self::with_catalog_assets) is enabled. A no-op
    /// otherwise.
    ///
    /// `target` is the (already attribute-substituted) image target as written
    /// in the macro; `imagesdir` is the value of the document `imagesdir`
    /// attribute at the point of reference, or `None` when it is unset.
    ///
    /// Takes `&self` so it can be called from the macros substitution step,
    /// which only holds a shared reference to the parser.
    pub(crate) fn register_image(&self, target: String, imagesdir: Option<String>) {
        if self.catalog_assets {
            self.catalog.borrow_mut().register_image(target, imagesdir);
        }
    }

    /// Records a referenced link target in the document catalog when
    /// [`catalog_assets`](Self::with_catalog_assets) is enabled. A no-op
    /// otherwise.
    ///
    /// `target` is the final link target as it appears in the rendered `href`
    /// (e.g. `https://example.org`, `mailto:fred@example.com`).
    ///
    /// Takes `&self` so it can be called from the macros substitution step,
    /// which only holds a shared reference to the parser.
    pub(crate) fn register_link(&self, target: String) {
        if self.catalog_assets {
            self.catalog.borrow_mut().register_link(target);
        }
    }

    /// Registers a callout number defined by a verbatim block.
    ///
    /// Takes `&self` so it can be called from the callouts substitution step,
    /// which only holds a shared reference to the parser.
    pub(crate) fn register_callout(&self, number: u32) {
        self.callouts.borrow_mut().current.push(number);
    }

    /// Returns `true` if a callout numbered `number` was registered for the
    /// current (not-yet-closed) callout list.
    pub(crate) fn callout_defined(&self, number: u32) -> bool {
        self.callouts.borrow().current.contains(&number)
    }

    /// Closes the current callout list, so callouts registered afterward belong
    /// to the next list.
    pub(crate) fn close_callout_list(&self) {
        self.callouts.borrow_mut().current.clear();
    }

    /// Returns the number of an already-defined footnote with the given ID, if
    /// one exists in the current document's footnote registry.
    ///
    /// Takes `&self` so it can be called from the macros substitution step,
    /// which only holds a shared reference to the parser.
    pub(crate) fn footnote_index_for_id(&self, id: &str) -> Option<String> {
        self.catalog
            .borrow()
            .footnote_with_id(id)
            .map(|f| f.index.clone())
    }

    /// Defines a new footnote, advancing the `footnote-number` counter and
    /// registering the footnote in the current document's registry. Returns the
    /// number assigned to the footnote.
    ///
    /// `source` is the span of the content the defining `footnote:[…]` macro
    /// was written in; its offset into the document source is recorded so a
    /// cross-reference warning can be anchored at the footnote rather than at
    /// the whole document. When the footnote is defined while substituting a
    /// privately-owned sub-source (a Markdown-style blockquote or an AsciiDoc
    /// table cell — see
    /// [`owned_subsource_depth`](Self::owned_subsource_depth)), that offset
    /// does not map to the document, so no location is recorded and
    /// resolution falls back to the whole-document span.
    ///
    /// Takes `&self` so it can be called during substitution. `template` is
    /// the single-pass builder's structured fold of the footnote's subtree
    /// (see [`fold_deferring_xrefs`]).
    ///
    /// [`fold_deferring_xrefs`]: crate::content::inline_builder::fold_deferring_xrefs
    pub(crate) fn define_footnote(
        &self,
        id: Option<&str>,
        template: Vec<XrefTemplatePiece>,
        xrefs: Vec<XrefSegment>,
        source: Span<'_>,
    ) -> String {
        // A footnote's text is extracted out of the block during macro
        // substitution, so any cross-reference inside it never reaches the
        // document-level resolution pass over block content. Those
        // cross-references are captured (as splice points in `template` plus
        // the `xrefs` segments) so they can be resolved alongside the block
        // references. The stored `text` is the unresolved fallback rendering
        // until then, so it is always clean.
        let (text, deferred) = if xrefs.is_empty() {
            // No cross-reference to defer: `template` holds no `Xref` piece
            // either (the fold never emits one without pushing its segment
            // into `xrefs`), so rendering it is just concatenating its
            // literal run — cheap enough to do directly, with no
            // `FootnoteDeferred` to construct or ever resolve again.
            (
                crate::content::render_xref_template(
                    &template,
                    &xrefs,
                    &*self.renderer,
                    &self.render_context(),
                ),
                None,
            )
        } else {
            let deferred =
                crate::content::FootnoteDeferred::new(template, xrefs, self.render_snapshot());

            let rendered = deferred.render(&*self.renderer);

            (rendered, Some(Box::new(deferred)))
        };

        // Footnotes are numbered consecutively throughout the document via the
        // `footnote-number` counter, which is seeded to `0` so the first
        // footnote is numbered `1`. The counter is a document-wide attribute,
        // so numbering continues across nested documents (AsciiDoc
        // table cells) even though the footnote *list* does not. The
        // counter honors any seed the document sets, so a non-integer
        // seed yields a non-integer number (matching Asciidoctor); the
        // value is therefore kept as a string.
        let index = self.counter(FOOTNOTE_NUMBER, None);

        // Record the defining occurrence's location only when it is locatable
        // in the document source. A footnote defined inside an owned
        // sub-source indexes that private source, whose offset would
        // misplace the warning, so it is left unrecorded (resolution
        // then falls back to the whole-document span).
        let location = if self.owned_subsource_depth == 0 {
            Some((source.byte_offset(), source.data().len()))
        } else {
            None
        };

        self.catalog.borrow_mut().register_footnote(FootnoteEntry {
            index: index.clone(),
            id: id.map(|s| s.to_owned()),
            text,
            deferred,
            location,
        });

        index
    }

    /// Removes and returns the current document's footnote list, leaving an
    /// empty list behind. Used to give a nested document (an AsciiDoc table
    /// cell) its own footnote registry; see [`restore_footnotes`].
    ///
    /// [`restore_footnotes`]: Self::restore_footnotes
    pub(crate) fn take_footnotes(&self) -> TakenFootnotes {
        self.catalog.borrow_mut().take_footnotes()
    }

    /// Restores a previously-[taken](Self::take_footnotes) footnote list,
    /// discarding any footnotes registered in the meantime (i.e. those defined
    /// inside the nested document).
    pub(crate) fn restore_footnotes(&self, footnotes: TakenFootnotes) {
        self.catalog.borrow_mut().restore_footnotes(footnotes);
    }

    /// Records the parser state that evaluating block metadata or a
    /// description list term can change, so that a speculative look-ahead can
    /// [undo](Self::roll_back_look_ahead) those changes.
    ///
    /// Deciding where a list item or paragraph ends means parsing the lines
    /// that follow it, which are parsed again (and kept) once they are reached.
    /// Substituting a title, an attribute list, or a term can advance a
    /// `{counter:…}`, register an anchor, a footnote (which also advances the
    /// `footnote-number` counter), an image, or a link, and record a warning.
    /// Without the roll-back each of these happens once per look-ahead as well
    /// as once for the kept parse.
    pub(crate) fn look_ahead_checkpoint(&self) -> LookAheadCheckpoint {
        LookAheadCheckpoint {
            counter_values: self.counter_values.borrow().clone(),
            locked_counter_values: self.locked_counter_values.borrow().clone(),
            catalog: self.catalog.borrow().checkpoint(),
            substitution_warnings: self.substitution_warnings_len(),
            attribute_expansion: self.attribute_expansion.get(),
        }
    }

    /// Undoes any change made since `checkpoint` was
    /// [taken](Self::look_ahead_checkpoint).
    pub(crate) fn roll_back_look_ahead(&self, checkpoint: LookAheadCheckpoint) {
        *self.counter_values.borrow_mut() = checkpoint.counter_values;
        *self.locked_counter_values.borrow_mut() = checkpoint.locked_counter_values;
        self.catalog.borrow_mut().roll_back(checkpoint.catalog);
        self.truncate_substitution_warnings(checkpoint.substitution_warnings);
        self.attribute_expansion.set(checkpoint.attribute_expansion);
    }

    /// Records the state that the substitution of a block title depends on.
    /// Followed by the substitution, [`end_title`](Self::end_title) and, once
    /// the block is parsed, [`replay_title`](Self::replay_title).
    pub(crate) fn title_replay(&self) -> TitleReplay {
        let warnings = self.substitution_warnings_len();
        let catalog = self.catalog.borrow().checkpoint();

        TitleReplay {
            attribute_values: self.attribute_values.clone(),
            attribute_contents: self.attribute_contents.clone(),
            counter_values: self.counter_values.borrow().clone(),
            locked_counter_values: self.locked_counter_values.borrow().clone(),
            catalog,
            catalog_after: catalog,
            assets: CatalogAssets::default(),
            warnings: warnings..warnings,
        }
    }

    /// Records in `replay` that the title is substituted.
    pub(crate) fn end_title(&self, replay: &mut TitleReplay) {
        replay.warnings.end = self.substitution_warnings_len();

        let catalog = self.catalog.borrow();
        replay.catalog_after = catalog.checkpoint();
        replay.assets = catalog.assets_since(replay.catalog);
    }

    /// Calls `substitute` to substitute a title again, with the parser's state
    /// as `values` says.
    ///
    /// Whatever the title counts was already counted the first time, so that is
    /// undone. What it registers (footnotes, images, and links) and its
    /// warnings replace the ones from the first time.
    pub(crate) fn replay_title<R>(
        &mut self,
        replay: &TitleReplay,
        values: TitleValues,
        substitute: impl Fn(&mut Self) -> R,
    ) -> R {
        // The title must not find its own footnotes from the first time.
        let footnotes = self.catalog.get_mut().take_footnotes_since(replay.catalog);
        let mut replayed = self.replay_title_once(replay, &values, None, &substitute);
        self.catalog.get_mut().put_back_footnotes(footnotes);

        let has_same_footnotes = replayed.assets.has_same_footnotes(&replay.assets);

        // With other attribute values, the title may have other footnotes. The
        // block may have used their numbers by now, so count on from there.
        if !has_same_footnotes {
            let number = self.counter_values.get_mut().get(FOOTNOTE_NUMBER).cloned();
            replayed = self.replay_title_once(replay, &values, number, &substitute);

            if let Some(last) = replayed.assets.footnotes.last() {
                self.counter_values
                    .get_mut()
                    .insert(FOOTNOTE_NUMBER.to_owned(), last.index.clone());
            }
        }

        self.catalog.get_mut().replace_assets(
            replay.catalog,
            replay.catalog_after,
            replayed.assets,
            has_same_footnotes,
        );

        self.substitution_warnings
            .get_mut()
            .splice(replay.warnings.clone(), replayed.warnings);

        replayed.result
    }

    /// Calls `substitute` for [`replay_title`](Self::replay_title), and undoes
    /// everything that it changes in the parser. If `footnote_number` is given,
    /// that is the value of the counter that numbers footnotes.
    fn replay_title_once<R>(
        &mut self,
        replay: &TitleReplay,
        values: &TitleValues,
        footnote_number: Option<String>,
        substitute: impl Fn(&mut Self) -> R,
    ) -> ReplayedTitle<R> {
        let checkpoint = self.look_ahead_checkpoint();
        let warnings_len = self.substitution_warnings_len();
        let attribute_values = self.attribute_values.clone();
        let attribute_contents = self.attribute_contents.clone();

        let mut counter_values = replay.counter_values.clone();

        match values {
            TitleValues::Before { name, number } => {
                self.attribute_values = replay.attribute_values.clone();
                self.attribute_contents = replay.attribute_contents.clone();
                counter_values.insert(name.clone(), number.clone());
            }

            TitleValues::Now => {
                // An attribute entry inside the block ends a counter that it
                // names.
                let current = self.counter_values.get_mut();

                for (name, _) in replay.counter_values.iter() {
                    if !current.contains_key(name) {
                        counter_values.remove(name);
                    }
                }

                for name in CAPTION_NUMBERS {
                    if let Some(number) = current.get(name) {
                        counter_values.insert(name.to_owned(), number.clone());
                    }
                }
            }
        }

        if let Some(number) = footnote_number {
            counter_values.insert(FOOTNOTE_NUMBER.to_owned(), number);
        }

        *self.counter_values.get_mut() = counter_values;
        *self.locked_counter_values.get_mut() = replay.locked_counter_values.clone();

        let result = substitute(self);

        let warnings = self.drain_substitution_warnings_since(warnings_len);
        let assets = self.catalog.get_mut().assets_since(checkpoint.catalog);

        self.roll_back_look_ahead(checkpoint);
        self.attribute_values = attribute_values;
        self.attribute_contents = attribute_contents;

        ReplayedTitle {
            result,
            assets,
            warnings,
        }
    }

    /// Records a warning produced while replacing attribute references.
    ///
    /// Takes `&self` so it can be called from the attributes substitution step,
    /// which only holds a shared reference to the parser. `source` locates the
    /// text the warning refers to; its byte offset and length are stored so a
    /// spanned [`Warning`] can be reconstructed later (see
    /// [`take_substitution_warnings`](Self::take_substitution_warnings)).
    pub(crate) fn record_substitution_warning(&self, source: Span<'_>, warning: WarningKind) {
        self.substitution_warnings
            .borrow_mut()
            .push(DeferredWarning {
                offset: source.byte_offset(),
                len: source.len(),
                warning,
                origin: None,
            });
    }

    /// Returns the number of substitution warnings recorded so far.
    ///
    /// Used together with [`truncate_substitution_warnings`] to discard
    /// warnings recorded while parsing an owned (e.g. include-expanded) source,
    /// whose offsets do not refer to the primary document source.
    ///
    /// [`truncate_substitution_warnings`]: Self::truncate_substitution_warnings
    pub(crate) fn substitution_warnings_len(&self) -> usize {
        self.substitution_warnings.borrow().len()
    }

    /// Discards any substitution warnings recorded since the buffer held `len`
    /// entries.
    pub(crate) fn truncate_substitution_warnings(&self, len: usize) {
        self.substitution_warnings.borrow_mut().truncate(len);
    }

    /// Moves the location of any substitution warning recorded since the buffer
    /// held `len` entries by `offset` bytes, for text that was substituted as a
    /// source of its own.
    pub(crate) fn move_substitution_warnings_since(&self, len: usize, offset: usize) {
        for warning in self.substitution_warnings.borrow_mut().iter_mut().skip(len) {
            warning.offset += offset;
        }
    }

    /// Removes and returns any substitution warnings recorded since the buffer
    /// held `len` entries.
    pub(crate) fn drain_substitution_warnings_since(&self, len: usize) -> Vec<DeferredWarning> {
        self.substitution_warnings.borrow_mut().split_off(len)
    }

    /// Records a recognition **diagnostic** the single-pass builder raises,
    /// into a buffer of its own.
    ///
    /// Deliberately *not*
    /// [`record_substitution_warning`](Self::record_substitution_warning)'s
    /// buffer. The builder runs against a counter-safe clone whose warning
    /// buffer is discarded, so its diagnostics have to be carried across to the
    /// real parser — but that clone's buffer also collects warnings the builder
    /// records **incidentally**: an [`Attrlist`](crate::attributes::Attrlist)
    /// parse expands attribute references over the list's own text, and where
    /// that text is a match string rather than document source, the resulting
    /// `attribute-missing` warning carries an offset that cannot be mapped
    /// back. Carrying the clone's whole buffer across would surface them
    /// mislocated against the document root
    /// (`passthrough_attrlist_drop_line_does_not_leak_a_mislocated_warning`
    /// catches it).
    ///
    /// So the two are kept apart at the source: this buffer holds only what the
    /// builder means to report, and only it is transplanted.
    pub(crate) fn record_builder_diagnostic(&self, source: Span<'_>, warning: WarningKind) {
        self.builder_diagnostics.borrow_mut().push(DeferredWarning {
            offset: source.byte_offset(),
            len: source.len(),
            warning,
            origin: None,
        });
    }

    /// The number of builder diagnostics recorded so far — the mark
    /// [`drain_builder_diagnostics_since`](Self::drain_builder_diagnostics_since)
    /// drains from.
    pub(crate) fn builder_diagnostics_len(&self) -> usize {
        self.builder_diagnostics.borrow().len()
    }

    /// Removes and returns the builder diagnostics recorded since the buffer
    /// held `len` entries — see
    /// [`record_builder_diagnostic`](Self::record_builder_diagnostic).
    ///
    /// Taken from a **mark** rather than wholesale, for the same reason
    /// [`drain_substitution_warnings_since`](Self::drain_substitution_warnings_since)
    /// is: a build can nest. `passthrough_text` re-enters
    /// `SubstitutionGroup::apply` for a passthrough body, and that call clones
    /// the parser it is given — copying this buffer along with everything else
    /// — so a nested drain that took the whole buffer would carry the *outer*
    /// build's pending diagnostics across a second time. Marking before each
    /// build and draining back to that mark leaves each build with exactly its
    /// own.
    pub(crate) fn drain_builder_diagnostics_since(&self, len: usize) -> Vec<DeferredWarning> {
        self.builder_diagnostics.borrow_mut().split_off(len)
    }

    /// Appends already-built warnings to this parser's buffer, in order.
    ///
    /// This is the counterpart to
    /// [`drain_substitution_warnings_since`](Self::drain_substitution_warnings_since),
    /// and it exists for one caller: the single-pass builder records its
    /// diagnostics against the counter-safe *clone*
    /// `SubstitutionGroup::apply` hands it, whose buffer is discarded with the
    /// clone, so they are drained from there and pushed here to reach the real
    /// parser. A [`DeferredWarning`] is plain data — an offset, a length, a
    /// [`WarningKind`] and an origin — so moving one between parsers loses
    /// nothing.
    ///
    /// A recognition diagnostic that *has* a node to hang on is replayed from
    /// the tree instead (see `apply_macro_side_effects`); this carries the ones
    /// that do not, which is why they are recorded where they are recognized
    /// rather than after the fact.
    pub(crate) fn push_substitution_warnings(&self, warnings: Vec<DeferredWarning>) {
        self.substitution_warnings.borrow_mut().extend(warnings);
    }

    /// Takes the substitution warnings recorded during parsing, leaving the
    /// buffer empty.
    pub(crate) fn take_substitution_warnings(&self) -> Vec<DeferredWarning> {
        std::mem::take(&mut *self.substitution_warnings.borrow_mut())
    }

    /// Returns `true` while the parser is parsing the content of an owned
    /// (include-expanded) AsciiDoc table cell, i.e. when a span's line indexes
    /// an owned copy rather than the document source.
    pub(crate) fn is_in_owned_cell_source(&self) -> bool {
        !self.owned_cell_source_maps.is_empty()
    }

    /// Pushes an owned cell's source map for the duration of its parse. Paired
    /// with [`pop_owned_cell_source_map`](Self::pop_owned_cell_source_map).
    pub(crate) fn push_owned_cell_source_map(&mut self, source_map: Arc<SourceMap>) {
        self.owned_cell_source_maps.push(source_map);
    }

    /// Pops the source map pushed by the matching
    /// [`push_owned_cell_source_map`](Self::push_owned_cell_source_map).
    pub(crate) fn pop_owned_cell_source_map(&mut self) {
        self.owned_cell_source_maps.pop();
    }

    /// Resolves a line number in the innermost owned cell's source back to the
    /// file and line it originally came from, using that cell's source map.
    ///
    /// Returns `None` when not inside an owned cell source.
    pub(crate) fn owned_cell_original_file_and_line(&self, line: usize) -> Option<SourceLine> {
        self.owned_cell_source_maps
            .last()
            .and_then(|sm| sm.original_file_and_line(line))
    }

    /// Records a warning raised by a directive at `line` in the innermost owned
    /// cell's source, resolving `line` to the file and line it originally came
    /// from so the warning can be surfaced later with a real cursor (see
    /// [`take_owned_cell_warnings`]).
    ///
    /// A no-op when not inside an owned cell source (the line does not resolve
    /// to an owned origin) — the caller only reaches this from an owned-cell
    /// parse, but the guard keeps a stray call from recording an unanchorable
    /// warning.
    ///
    /// Takes `&self`: an owned-cell parse holds the parser mutably behind a
    /// `self_cell` construction closure, so recording goes through interior
    /// mutability.
    ///
    /// [`take_owned_cell_warnings`]: Self::take_owned_cell_warnings
    pub(crate) fn record_owned_cell_warning(
        &self,
        line: usize,
        warning: WarningKind,
        origin_override: Option<SourceLine>,
    ) {
        // A no-output directive that originated in a file the cell *included*
        // carries a true `(file, line)` origin already; prefer it. Otherwise
        // resolve the cell's own directive line through the enclosing owned
        // cell's source map.
        let origin = origin_override.or_else(|| self.owned_cell_original_file_and_line(line));
        if let Some(origin) = origin {
            self.owned_cell_warnings
                .borrow_mut()
                .push(ResolvedWarning { origin, warning });
        }
    }

    /// Returns how many owned-cell warnings are queued, as a mark for
    /// [`rebase_owned_cell_warnings_since`](Self::rebase_owned_cell_warnings_since).
    pub(crate) fn owned_cell_warnings_len(&self) -> usize {
        self.owned_cell_warnings.borrow().len()
    }

    /// Rewrites the origin of every owned-cell warning queued since `mark`
    /// with `rebase`.
    ///
    /// An owned cell's source map numbers the cell's own lines from 1, so a
    /// warning queued while the cell was parsed is located relative to the
    /// cell. Once the cell is parsed, its caller rebases those warnings onto
    /// the source the cell was sliced from.
    pub(crate) fn rebase_owned_cell_warnings_since(
        &self,
        mark: usize,
        rebase: impl Fn(SourceLine) -> SourceLine,
    ) {
        for rw in self.owned_cell_warnings.borrow_mut().iter_mut().skip(mark) {
            rw.origin = rebase(rw.origin.clone());
        }
    }

    /// Takes the owned-cell warnings recorded during parsing, leaving the
    /// buffer empty.
    pub(crate) fn take_owned_cell_warnings(&self) -> Vec<ResolvedWarning> {
        std::mem::take(&mut *self.owned_cell_warnings.borrow_mut())
    }

    /// Resolves the separator used in auto-generated IDs from the `idseparator`
    /// attribute, as Asciidoctor's `Section.generate_id` does: `_` when the
    /// attribute is unset, `None` (no separator) when it is set to an empty
    /// value, and otherwise only its first character.
    pub(crate) fn id_separator(&self) -> Option<char> {
        match &*self.attribute_value("idseparator") {
            InterpretedValue::Unset => Some('_'),
            InterpretedValue::Set => None,
            InterpretedValue::Value(value) => value.chars().next(),
        }
    }

    /// Generate a unique ID derived from `base_id` and register it in the
    /// document catalog, returning the ID that was assigned.
    pub(crate) fn generate_and_register_unique_id(
        &self,
        base_id: &str,
        reftext: Option<&str>,
        ref_type: RefType,
    ) -> String {
        // A synthetic ID that collides with an existing one is enumerated using
        // the `idseparator` (e.g. `_section_one`, `_section_one_2`), matching
        // Ruby Asciidoctor — not a hardcoded hyphen. An empty separator
        // appends the number directly (`_section_one2`).
        let separator = self
            .id_separator()
            .map(|c| c.to_string())
            .unwrap_or_default();

        self.catalog
            .borrow_mut()
            .generate_and_register_unique_id(base_id, reftext, ref_type, &separator)
    }

    /// Takes the catalog from the parser, transferring ownership and leaving an
    /// empty catalog in its place.
    ///
    /// This is used by `Document::parse` to transfer the catalog from the
    /// parser to the document at the end of parsing.
    pub(crate) fn take_catalog(&mut self) -> Catalog {
        std::mem::take(&mut *self.catalog.borrow_mut())
    }

    /// Returns a read-only borrow of the parser's current reference catalog,
    /// without taking it.
    ///
    /// Used to resolve cross-references discovered outside the document's own
    /// block tree (e.g. docinfo content) against the catalog while it is still
    /// held by the parser — after the document body has been parsed (so the
    /// catalog is complete) but before [`take_catalog`](Self::take_catalog)
    /// transfers it to the `Document`.
    ///
    /// Tests also use it to inspect a registration recorded via
    /// [`register_image`](Self::register_image) or
    /// [`register_link`](Self::register_link) directly against this `Parser`,
    /// without going through a full [`Document`] parse (whose own
    /// [`catalog`](crate::document::Document::catalog) is a separate, later
    /// snapshot).
    pub(crate) fn catalog(&self) -> std::cell::Ref<'_, Catalog> {
        self.catalog.borrow()
    }

    /// Sets the value of an [intrinsic attribute] from a boolean flag.
    ///
    /// A boolean `true` is interpreted as "set." A boolean `false` is
    /// interpreted as "unset."
    ///
    /// Intrinsic attributes are set automatically by the processor. These
    /// attributes provide information about the document being processed (e.g.,
    /// `docfile`), the security mode under which the processor is running
    /// (e.g., `safe-mode-name`), and information about the user’s environment
    /// (e.g., `user-home`).
    ///
    /// `options` is usually just a [`ModificationContext`]; see
    /// [`with_intrinsic_attribute()`] and [`IntrinsicAttributeOptions`].
    ///
    /// Subsequent calls to this function or [`with_intrinsic_attribute()`] are
    /// always permitted. The last such call for any given attribute name takes
    /// precedence.
    ///
    /// [intrinsic attribute]: https://docs.asciidoctor.org/asciidoc/latest/attributes/document-attributes-ref/#intrinsic-attributes
    ///
    /// [`with_intrinsic_attribute()`]: Self::with_intrinsic_attribute
    #[must_use]
    pub fn with_intrinsic_attribute_bool<N: AsRef<str>>(
        self,
        name: N,
        value: bool,
        options: impl Into<IntrinsicAttributeOptions>,
    ) -> Self {
        let value = if value {
            InterpretedValue::Set
        } else {
            InterpretedValue::Unset
        };

        self.set_intrinsic_attribute(name.as_ref(), value, options.into())
    }

    /// Pins the reference time (the value of "now") used to compute the
    /// time-dependent document attributes, for reproducible output.
    ///
    /// AsciiDoc derives `localdate`, `localtime`, `localdatetime`, and
    /// `localyear` from the current wall-clock time, and `docdate`, `doctime`,
    /// `docdatetime`, and `docyear` from the source file's modification time
    /// (falling back to "now" when no modification time is known). Because
    /// those values change from run to run, any output that embeds them is
    /// not reproducible. Supplying a [`ReferenceTime`] pins "now" to a
    /// fixed instant so the computed attributes are stable.
    ///
    /// This is the API counterpart of the `SOURCE_DATE_EPOCH` environment
    /// variable; a value set here takes precedence over that variable. To pin
    /// only the source-modification time that drives the `doc*` attributes
    /// (leaving `local*` on the real clock), use [`with_input_mtime`] instead;
    /// an [`with_input_mtime`] value takes precedence over this one for the
    /// `doc*` attributes.
    ///
    /// A value set via the document header or body (e.g. an explicit
    /// `:docdate:`) still wins over the computed default.
    ///
    /// [`with_input_mtime`]: Self::with_input_mtime
    #[must_use]
    pub fn with_reference_time(mut self, reference_time: ReferenceTime) -> Self {
        self.reference_time = Some(reference_time);
        self
    }

    /// Pins the modification time of the source document, which drives the
    /// `docdate`, `doctime`, `docdatetime`, and `docyear` attributes.
    ///
    /// This mirrors Asciidoctor's `input_mtime` option: the `local*` attributes
    /// continue to reflect "now" (the real clock, a [`with_reference_time`]
    /// value, or `SOURCE_DATE_EPOCH`), while the `doc*` attributes reflect the
    /// supplied source modification time. A value set here takes precedence
    /// over a [`with_reference_time`] value for the `doc*` attributes.
    ///
    /// A value set via the document header or body (e.g. an explicit
    /// `:docdate:`) still wins over the computed default.
    ///
    /// [`with_reference_time`]: Self::with_reference_time
    #[must_use]
    pub fn with_input_mtime(mut self, input_mtime: ReferenceTime) -> Self {
        self.input_mtime = Some(input_mtime);
        self
    }

    /// Resolves a time-dependent document attribute (`docdate`, `doctime`,
    /// `docdatetime`, `docyear`, or a `local*` sibling) on demand, returning
    /// `None` for any other name (or when the attribute resolves to no value,
    /// as `docyear` / `localyear` do for an explicit date without a `YYYY-`
    /// prefix).
    ///
    /// The reference instant is captured lazily on the first such read of a
    /// parse and cached (see [`datetime_context`](Self::datetime_context)), so
    /// a parse that never references a time-dependent attribute does no
    /// clock, environment, or allocation work, and repeated reads observe
    /// one consistent instant. An explicit value assigned via the API,
    /// header, or body always wins; the derived `*year` / `*datetime` are
    /// computed from whichever value each sibling resolves to. See
    /// [`DatetimeContext`].
    ///
    /// Takes `&self` so it can be called from the shared-reference attribute
    /// readers (which the substitution code paths reach with only a `&Parser`);
    /// the lazy capture goes through the [`RefCell`].
    fn resolve_datetime_attribute(&self, name: &str) -> Option<InterpretedValue> {
        if !is_datetime_attribute(name) {
            return None;
        }

        let context = {
            let mut slot = self.datetime_context.borrow_mut();
            slot.get_or_insert_with(|| {
                DatetimeContext::capture(self.reference_time.as_ref(), self.input_mtime.as_ref())
            })
            .clone()
        };

        context
            .resolve(name, |sibling| self.stored_datetime_override(sibling))
            .map(InterpretedValue::Value)
    }

    /// Returns the *explicitly-set* value of `name` from the per-parser
    /// attribute map, as an owned string (a value-less "set" reads as an empty
    /// string), or `None` when it has no such entry.
    ///
    /// This reads only the stored overrides — never the on-the-fly datetime
    /// resolution — so it can supply the explicit sibling values
    /// [`resolve_datetime_attribute`](Self::resolve_datetime_attribute) needs
    /// without recursing. It mirrors the Ruby truthiness the datetime
    /// computation relies on (`attrs['docdate']`), where any present value —
    /// including an empty string — counts as explicitly supplied.
    fn stored_datetime_override(&self, name: &str) -> Option<String> {
        self.attribute_values
            .get(name)
            .and_then(|av| match &av.value {
                InterpretedValue::Value(value) => Some(value.clone()),
                InterpretedValue::Set => Some(String::new()),
                InterpretedValue::Unset => None,
            })
    }

    /// Replace the default [`InlineRenderer`] for this parser.
    ///
    /// The default implementation of [`InlineRenderer`] that is
    /// provided is suitable for HTML5 rendering. If you are targeting a
    /// different back-end rendering, you will need to provide your own
    /// implementation and set it using this call before parsing.
    #[must_use]
    pub fn with_inline_renderer<ISR: InlineRenderer + 'static>(mut self, renderer: ISR) -> Self {
        self.renderer = Arc::new(renderer);
        self
    }

    /// Sets the name of the primary file to be parsed when [`parse()`] is
    /// called.
    ///
    /// This name will be used for any error messages detected in this file and
    /// also will be passed to [`IncludeFileHandler::resolve_target()`] as the
    /// `source` argument for any `include::` file resolution requests from this
    /// file.
    ///
    /// [`parse()`]: Self::parse
    /// [`IncludeFileHandler::resolve_target()`]: crate::parser::IncludeFileHandler::resolve_target
    #[must_use]
    pub fn with_primary_file_name<S: AsRef<str>>(mut self, name: S) -> Self {
        self.primary_file_name = Some(name.as_ref().to_owned());
        self
    }

    /// Sets the [`IncludeFileHandler`] for this parser.
    ///
    /// The include file handler is responsible for resolving `include::`
    /// directives encountered during preprocessing. If no handler is provided,
    /// include directives will be ignored.
    ///
    /// [`IncludeFileHandler`]: crate::parser::IncludeFileHandler
    #[must_use]
    pub fn with_include_file_handler<IFH: IncludeFileHandler + 'static>(
        mut self,
        handler: IFH,
    ) -> Self {
        self.include_file_handler = Some(Arc::new(handler));
        self
    }

    /// Sets the [`DocinfoFileHandler`] for this parser.
    ///
    /// The docinfo file handler is responsible for providing the content of
    /// [docinfo files] requested while resolving a document's docinfo (see the
    /// `docinfo` attribute). If no handler is provided, no docinfo content is
    /// resolved and [`Document::docinfo`] returns an empty string for every
    /// location.
    ///
    /// [`DocinfoFileHandler`]: crate::parser::DocinfoFileHandler
    /// [docinfo files]: https://docs.asciidoctor.org/asciidoc/latest/docinfo/
    /// [`Document::docinfo`]: crate::Document::docinfo
    #[must_use]
    pub fn with_docinfo_file_handler<DFH: DocinfoFileHandler + 'static>(
        mut self,
        handler: DFH,
    ) -> Self {
        self.docinfo_file_handler = Some(Arc::new(handler));
        self
    }

    /// Sets the [`SvgFileHandler`] for this parser.
    ///
    /// The SVG file handler is responsible for providing the raw contents of an
    /// SVG file requested by an inline image with the `inline` option (e.g.
    /// `image:diagram.svg[opts=inline]`). If no handler is provided, inline SVG
    /// images fall back to rendering their alt text.
    ///
    /// [`SvgFileHandler`]: crate::parser::SvgFileHandler
    #[must_use]
    pub fn with_svg_file_handler<SFH: SvgFileHandler + 'static>(mut self, handler: SFH) -> Self {
        Arc::make_mut(&mut self.render_config).svg_file_handler = Some(Arc::new(handler));
        self
    }

    /// Sets the [`ImageFileHandler`] for this parser.
    ///
    /// The image file handler is responsible for providing the raw bytes of an
    /// image that must be embedded as a `data:` URI — i.e. when the `data-uri`
    /// document attribute is set and the safe mode is below
    /// [`SafeMode::Secure`]. If no handler is provided (or it cannot find the
    /// file), such images fall back to an ordinary web path, exactly as if
    /// `data-uri` were not set.
    ///
    /// [`ImageFileHandler`]: crate::parser::ImageFileHandler
    #[must_use]
    pub fn with_image_file_handler<IFH: ImageFileHandler + 'static>(
        mut self,
        handler: IFH,
    ) -> Self {
        Arc::make_mut(&mut self.render_config).image_file_handler = Some(Arc::new(handler));
        self
    }

    /// Sets the [`PathResolver`] for this parser.
    ///
    /// The path resolver turns an asset target (an image `src`, a stylesheet
    /// href, and so on) into the clean, resolved path that appears in the
    /// rendered output. The default is [`DefaultPathResolver`], which mirrors
    /// Ruby Asciidoctor. A host that needs custom path or URL rewriting — a
    /// virtual filesystem, a content root, URL slugs — can supply its own
    /// implementation here.
    ///
    /// [`PathResolver`]: crate::parser::PathResolver
    /// [`DefaultPathResolver`]: crate::parser::DefaultPathResolver
    #[must_use]
    pub fn with_path_resolver<PR: PathResolver + 'static>(mut self, path_resolver: PR) -> Self {
        Arc::make_mut(&mut self.render_config).path_resolver = Arc::new(path_resolver);
        self
    }

    /// Enables or disables cataloging of referenced image assets.
    ///
    /// When enabled (Asciidoctor's `catalog_assets` API option), each image
    /// referenced by an `image:`/`image::` macro is recorded in the document
    /// catalog and can be retrieved afterward via
    /// [`Catalog::images`](crate::document::Catalog::images). The default is
    /// disabled, in which case no image references are recorded.
    #[must_use]
    pub fn with_catalog_assets(mut self, catalog_assets: bool) -> Self {
        self.catalog_assets = catalog_assets;
        self
    }

    /// Sets the [`SafeMode`] under which the document is parsed and rendered.
    ///
    /// The default is [`SafeMode::Secure`], the most conservative setting.
    /// Relaxing the safe mode enables security-sensitive rendering behavior,
    /// such as rendering an interactive SVG image as an `<object>` element.
    ///
    /// Every mode except [`SafeMode::Unsafe`] caps resolved attribute values at
    /// `4096` bytes by default (the `max-attribute-value-size` attribute; Ruby
    /// Asciidoctor applies that default only at `Secure`). Under `Unsafe`, a
    /// document can expand nested attribute references without bound, so set
    /// an explicit limit with [`with_intrinsic_attribute`] if the input is not
    /// fully trusted.
    ///
    /// [`with_intrinsic_attribute`]: Self::with_intrinsic_attribute
    /// [`SafeMode`]: crate::SafeMode
    #[must_use]
    pub fn with_safe_mode(mut self, safe: SafeMode) -> Self {
        self.safe = safe;
        self.apply_safe_mode_attributes();

        self.capture_attribute_baseline();

        self
    }

    /// Overrides the `safe-mode-*` family of [intrinsic attributes] from the
    /// current safe mode.
    ///
    /// These attributes let a document (or a downstream converter) inspect the
    /// security mode under which it is being processed:
    ///
    /// * `safe-mode-level` — the numeric level (`0`, `1`, `10`, or `20`).
    /// * `safe-mode-name` — the lowercase mode name (`unsafe`, `safe`,
    ///   `server`, or `secure`).
    /// * `safe-mode-<name>` — a single flag attribute (set to an empty value)
    ///   naming the active mode; the flags for the other modes are absent so
    ///   that a reference to them resolves literally.
    ///
    /// Only `safe-mode-level` and `safe-mode-name` are stored here (shadowing
    /// their built-in Secure-mode defaults). The active `safe-mode-<name>` flag
    /// is synthesized on the fly from `safe-mode-name` (see
    /// [`synthesized_attr`]), so exactly one flag is ever defined and the
    /// inactive flags stay absent without any per-mode bookkeeping here.
    ///
    /// All of these are read-only from the document's perspective (they can
    /// only be established via the API), matching Ruby Asciidoctor.
    ///
    /// [intrinsic attributes]: https://docs.asciidoctor.org/asciidoc/latest/attributes/document-attributes-ref/#intrinsic-attributes
    fn apply_safe_mode_attributes(&mut self) {
        let intrinsic = |value: InterpretedValue| AttributeValue {
            modification_context: ModificationContext::ApiOnly,
            silent_when_locked: false,
            value,
        };

        let attrs = &mut self.attribute_values;
        attrs.insert(
            "safe-mode-level".to_string(),
            intrinsic(InterpretedValue::Value(self.safe.level().to_string())),
        );
        attrs.insert(
            "safe-mode-name".to_string(),
            intrinsic(InterpretedValue::Value(self.safe.name().to_string())),
        );

        // NOTE: `max-attribute-value-size` is deliberately *not* touched here.
        // Its mode-aware default is resolved as a mode-aware synthesized
        // attribute in [`effective_attribute`](Self::effective_attribute), so a
        // caller's explicit limit (which lives in `attribute_values`) is never
        // clobbered by a safe-mode change, whatever the builder-call order.
    }

    /// Returns the [`SafeMode`] under which this parser operates.
    ///
    /// [`SafeMode`]: crate::SafeMode
    pub fn safe_mode(&self) -> SafeMode {
        self.safe
    }

    /// Returns the [`ImageFileHandler`] registered on this parser, if any.
    ///
    /// Returns `None` when no handler was registered via
    /// [`with_image_file_handler`].
    ///
    /// A renderer is handed a [`RenderContext`] rather than a parser, so a
    /// custom [`InlineRenderer`] that resolves image URIs itself
    /// (rather than inheriting [`image_uri`]'s default `data-uri` embedding)
    /// reaches the handler through
    /// [`RenderContext::image_file_handler`] instead of here. This accessor is
    /// for a caller that holds the parser.
    ///
    /// [`ImageFileHandler`]: crate::parser::ImageFileHandler
    /// [`InlineRenderer`]: crate::parser::InlineRenderer
    /// [`image_uri`]: crate::parser::InlineRenderer::image_uri
    /// [`with_image_file_handler`]: Self::with_image_file_handler
    pub fn image_file_handler(&self) -> Option<&dyn ImageFileHandler> {
        self.render_config.image_file_handler.as_deref()
    }

    /// Returns the [`SvgFileHandler`] registered on this parser, if any.
    ///
    /// Returns `None` when no handler was registered via
    /// [`with_svg_file_handler`].
    ///
    /// A renderer is handed a [`RenderContext`] rather than a parser, so a
    /// custom [`InlineRenderer`] that renders inline SVG images
    /// itself (rather than inheriting [`render_image`]'s `opts=inline`
    /// handling) reaches the handler through
    /// [`RenderContext::svg_file_handler`] instead of here. This accessor is
    /// for a caller that holds the parser.
    ///
    /// [`SvgFileHandler`]: crate::parser::SvgFileHandler
    /// [`InlineRenderer`]: crate::parser::InlineRenderer
    /// [`render_image`]: crate::parser::InlineRenderer::render_image
    /// [`with_svg_file_handler`]: Self::with_svg_file_handler
    pub fn svg_file_handler(&self) -> Option<&dyn SvgFileHandler> {
        self.render_config.svg_file_handler.as_deref()
    }

    /// Returns the [`InlineRenderer`] this parser renders inline content with.
    ///
    /// This is the renderer set via [`with_inline_renderer`], or the default
    /// [`HtmlInlineRenderer`] when none was set.
    ///
    /// [`InlineRenderer`]: crate::parser::InlineRenderer
    /// [`HtmlInlineRenderer`]: crate::parser::HtmlInlineRenderer
    /// [`with_inline_renderer`]: Self::with_inline_renderer
    pub fn inline_renderer(&self) -> &dyn InlineRenderer {
        self.renderer.as_ref()
    }

    /// Returns the [`PathResolver`] this parser resolves asset targets with.
    ///
    /// This is the resolver set via [`with_path_resolver`], or the default
    /// [`DefaultPathResolver`] when none was set. A renderer reaches the same
    /// resolver through [`RenderContext::path_resolver`].
    ///
    /// [`PathResolver`]: crate::parser::PathResolver
    /// [`DefaultPathResolver`]: crate::parser::DefaultPathResolver
    /// [`with_path_resolver`]: Self::with_path_resolver
    pub fn path_resolver(&self) -> &dyn PathResolver {
        self.render_config.path_resolver.as_ref()
    }

    /// Returns the [`IncludeFileHandler`] registered on this parser, if any.
    ///
    /// Returns `None` when no handler was registered via
    /// [`with_include_file_handler`].
    ///
    /// [`IncludeFileHandler`]: crate::parser::IncludeFileHandler
    /// [`with_include_file_handler`]: Self::with_include_file_handler
    pub fn include_file_handler(&self) -> Option<&dyn IncludeFileHandler> {
        self.include_file_handler.as_deref()
    }

    /// Returns the [`DocinfoFileHandler`] registered on this parser, if any.
    ///
    /// Returns `None` when no handler was registered via
    /// [`with_docinfo_file_handler`].
    ///
    /// [`DocinfoFileHandler`]: crate::parser::DocinfoFileHandler
    /// [`with_docinfo_file_handler`]: Self::with_docinfo_file_handler
    pub fn docinfo_file_handler(&self) -> Option<&dyn DocinfoFileHandler> {
        self.docinfo_file_handler.as_deref()
    }

    /// Returns the name of the primary file to be parsed, if one was set via
    /// [`with_primary_file_name`].
    ///
    /// [`with_primary_file_name`]: Self::with_primary_file_name
    pub fn primary_file_name(&self) -> Option<&str> {
        self.primary_file_name.as_deref()
    }

    /// Returns `true` if referenced image assets are recorded in the document
    /// catalog, as configured via [`with_catalog_assets`].
    ///
    /// [`with_catalog_assets`]: Self::with_catalog_assets
    pub fn catalog_assets(&self) -> bool {
        self.catalog_assets
    }

    /// Returns the fixed reference time set via [`with_reference_time`], if
    /// any.
    ///
    /// [`with_reference_time`]: Self::with_reference_time
    pub fn reference_time(&self) -> Option<&ReferenceTime> {
        self.reference_time.as_ref()
    }

    /// Returns the source modification time set via [`with_input_mtime`], if
    /// any.
    ///
    /// [`with_input_mtime`]: Self::with_input_mtime
    pub fn input_mtime(&self) -> Option<&ReferenceTime> {
        self.input_mtime.as_ref()
    }

    /// Returns the document name (`docname`): the base name of the primary
    /// file, stripped of its directory and final extension.
    ///
    /// An explicitly-set `docname` attribute (e.g. via
    /// [`with_intrinsic_attribute`]) takes precedence and is returned verbatim,
    /// mirroring Asciidoctor's model where `doc.attributes['docname']` is the
    /// single source of truth (seeded from the primary file name at load time,
    /// but overridable through the API). Only when no `docname` attribute is
    /// set does this fall back to deriving the stem from the primary file
    /// name.
    ///
    /// This is the `<docname>` used to build private docinfo file names (e.g.
    /// `mydoc-docinfo.html` for `mydoc.adoc`). Returns `None` when neither a
    /// `docname` attribute nor a primary file name has been set, in which case
    /// private docinfo files cannot be resolved.
    ///
    /// [`with_intrinsic_attribute`]: Self::with_intrinsic_attribute
    pub(crate) fn docname(&self) -> Option<String> {
        // An explicitly-set `docname` attribute is the source of truth.
        if let Some(docname) = self.attribute_value("docname").as_str()
            && !docname.is_empty()
        {
            return Some(docname.to_string());
        }

        let primary = self.primary_file_name.as_deref()?;

        // Strip the directory portion (handling both separators, since the
        // primary file name may have been supplied on either platform).
        let base = primary.rsplit(['/', '\\']).next().unwrap_or(primary);

        // Strip a single trailing extension, if present. A leading-dot name
        // (e.g. `.adoc`) is treated as having no extension and is kept whole as
        // the stem, matching Ruby's `File.basename(".adoc", ".*")`.
        let stem = match base.rfind('.') {
            Some(0) | None => base,
            Some(idx) => &base[..idx],
        };

        if stem.is_empty() {
            None
        } else {
            Some(stem.to_string())
        }
    }

    /// Returns `true` if the AsciiDoc file named by `key` (an inter-document
    /// xref path — relative to this document, AsciiDoc extension removed) was
    /// included into this document *in full* by the preprocessor.
    ///
    /// A cross reference to such a file collapses to a same-document reference,
    /// since the file's anchors are now part of this document. Takes `&self` so
    /// it can be called from an inline-substitution
    /// [`Replacer`](regex::Replacer) that holds only a shared reference to
    /// the parser. See
    /// [`Catalog::include_is_full`](crate::document::Catalog::include_is_full).
    pub(crate) fn catalog_include_is_full(&self, key: &str) -> bool {
        self.catalog.borrow().include_is_full(key)
    }

    /// Records an included AsciiDoc file in the document catalog's include
    /// registry, mid-parse.
    ///
    /// `Parser::parse_deferred` seeds the registry with the outermost
    /// document's own includes before parsing begins; this entry point is for
    /// an include performed while a nested scope with a shared catalog — an
    /// AsciiDoc table cell — is parsed. Takes `&self` for the same reason as
    /// [`catalog_include_is_full`](Self::catalog_include_is_full). See
    /// [`Catalog::register_include`](crate::document::Catalog::register_include).
    pub(crate) fn register_include(&self, key: &str, full: bool) {
        self.catalog.borrow_mut().register_include(key, full);
    }

    /// Called from [`Header::parse()`] to accept or reject an attribute value.
    /// Returns whether the value was stored.
    ///
    /// [`Header::parse()`]: crate::document::Header::parse
    pub(crate) fn set_attribute_from_header<'src>(
        &mut self,
        attr: &Attribute<'src>,
        warnings: &mut Vec<Warning<'src>>,
    ) -> bool {
        // The header of an AsciiDoc table cell's nested document lies in the
        // body of the document that holds the table, so an entry in it is
        // accepted or rejected as an entry in that body is: by the body's
        // modification contexts, and by the locks on what the cell inherited.
        if self.nested_document_depth > 0 {
            return self.set_attribute_from_body(attr, warnings);
        }

        let attr_name = remap_attr_name(attr.name().data());

        // The derived backend-family namespace is a read-only synthesized
        // intrinsic; a document must not write any of it (see
        // [`is_reserved_derived_attr`]).
        if is_reserved_derived_attr(&attr_name) {
            return false;
        }

        // Verify that we have permission to overwrite any existing attribute
        // value, considering both a per-parser entry and the shared built-in
        // default it would shadow (a built-in such as `max-include-depth` is
        // `ApiOnly`), and the lock on the inactive `safe-mode-*` flags.
        if let Some(existing_attr) = self.effective_attribute_for_write(&attr_name)
            && (existing_attr.modification_context == ModificationContext::ApiOnly
                || existing_attr.modification_context == ModificationContext::ApiOrDocumentBody)
        {
            // A silently-locked intrinsic rejects the write without recording a
            // warning (see `AttributeValue::silent_when_locked`).
            if !existing_attr.silent_when_locked {
                warnings.push(Warning::new(
                    attr.span(),
                    WarningKind::AttributeValueIsLocked { name: attr_name },
                ));
            }
            return false;
        }

        let mut value = attr.value().clone();

        // A relative `leveloffset` (`+N` / `-N`) accumulates on top of the
        // offset already in effect; resolve it to an absolute value so the
        // stored attribute is always a plain integer, and warn if the result is
        // so extreme that no heading could ever land in the valid level range.
        if attr_name == "leveloffset" {
            value = self.resolve_leveloffset_and_warn(attr, value, warnings);
        }

        // Cap the resolved value at `max-attribute-value-size` bytes (a no-op
        // unless that limit is in force — by default, in every mode but
        // Unsafe).
        value = self.limit_attribute_value_size(value);

        // `notitle` and `showtitle` are inverse spellings of one title-
        // visibility toggle; keep the partner in sync (see
        // [`apply_title_visibility_linkage`](Self::apply_title_visibility_linkage)).
        // A document header entry must not use the linkage to route around a
        // lock on the partner spelling, so the lock is enforced here. A
        // locked `showtitle` also vetoes a conflicting `notitle` entry
        // outright (see the method doc), so the write is dropped entirely in
        // that case.
        if !self.apply_title_visibility_linkage(
            &attr_name,
            &value,
            ModificationContext::Anywhere,
            false,
            Some(DocumentWriteScope::Header),
        ) {
            return false;
        }

        let attribute_value = AttributeValue {
            modification_context: ModificationContext::Anywhere,
            silent_when_locked: false,
            value,
        };

        // An explicit assignment supersedes (and resets) any counter of the
        // same name.
        self.reset_counter(&attr_name);

        // The derived `backend-html5-doctype-*` attribute tracks `doctype`
        // automatically (it is synthesized on lookup), so no refresh is needed.
        self.record_attribute_content(&attr_name, attr);
        self.attribute_values.insert(attr_name, attribute_value);

        true
    }

    /// Records the inline tree of the value that `attr` assigns to the
    /// attribute `name`, or forgets the one an earlier entry left there.
    fn record_attribute_content(&mut self, name: &str, attr: &Attribute<'_>) {
        match attr.value_content() {
            Some(content) => self
                .attribute_contents
                .insert(name.to_owned(), Arc::clone(content)),
            None => self.attribute_contents.remove(name),
        }
    }

    /// Called from [`Header::parse()`] with the title of the document, once
    /// its header has been parsed, for
    /// [`reference_title`](Self::reference_title) to give out.
    ///
    /// The header of an AsciiDoc table cell's nested document does not change
    /// it: a reference to the document as a whole names the outermost
    /// document, whatever title the cell gives itself.
    ///
    /// [`Header::parse()`]: crate::document::Header::parse
    pub(crate) fn set_document_title(&mut self, title: Option<&str>) {
        if self.nested_document_depth == 0 {
            self.document_title = title.map(str::to_owned);
        }
    }

    /// The title a cross reference to the document as a whole shows, unless the
    /// `title` attribute is set (see
    /// [`document_title_attribute`](Self::document_title_attribute)): the
    /// document's title, fully substituted, as its header left it. It can be
    /// empty (`= {empty}`). `None` when the document has no title.
    ///
    /// This is not the `doctitle` attribute, which holds the title with only
    /// the header substitutions applied, and which an attribute entry in the
    /// body may change or unset. Neither affects the document's title, which
    /// is what Asciidoctor shows (`Document#xreftext`).
    ///
    /// Inside an AsciiDoc table cell this is still the title of the outermost
    /// document, which is what such a reference names in Asciidoctor
    /// (`get_root_document`), although the cell does not see that document's
    /// `doctitle` attribute.
    pub(crate) fn reference_title(&self) -> Option<&str> {
        self.document_title.as_deref()
    }

    /// The outermost document's `reftext` attribute in effect here, unless it
    /// is unset or empty. It is the text that a reference to that document
    /// shows in place of its title.
    pub(crate) fn document_reftext(&self) -> Option<String> {
        if self.nested_document_depth > 0 {
            return self.enclosing_reftext.clone();
        }

        self.attribute_value("reftext")
            .as_str()
            .filter(|reftext| !reftext.is_empty())
            .map(str::to_owned)
    }

    /// The outermost document's `title` attribute, if the text being
    /// substituted sees it set (see [`TitleTiming`]). While it is set, even to
    /// an empty value, it is the document's title for a reference to the
    /// document, ahead of the title in the header: Asciidoctor's
    /// `Document#doctitle` reads it first.
    pub(crate) fn document_title_attribute(&self) -> Option<String> {
        if self.nested_document_depth > 0 {
            return match self.title_timing {
                TitleTiming::Parse => self.enclosing_parse_title.clone(),
                TitleTiming::Body | TitleTiming::TableOfContents => self.enclosing_title.clone(),
            };
        }

        self.set_value("title")
    }

    /// The text of the attribute `name`, which is empty for one set to no
    /// value. `None` when it is unset.
    fn set_value(&self, name: &str) -> Option<String> {
        let value = self.attribute_value(name);

        (*value != InterpretedValue::Unset).then(|| value.as_str().unwrap_or_default().to_owned())
    }

    /// When the text being substituted is converted.
    pub(crate) fn title_timing(&self) -> TitleTiming {
        self.title_timing
    }

    /// Runs `convert`, which substitutes a text that Asciidoctor converts at
    /// `timing`, with the `title` attribute as such a text sees it.
    pub(crate) fn with_title_timing<R>(
        &mut self,
        timing: TitleTiming,
        convert: impl FnOnce(&mut Self) -> R,
    ) -> R {
        let title = match timing {
            TitleTiming::Body => None,
            TitleTiming::Parse if self.title_attribute.changed_in_body => None,
            TitleTiming::Parse | TitleTiming::TableOfContents => {
                Some(self.title_attribute.header.clone())
            }
        };

        let saved = title.map(|title| self.replace_title_attribute(title));
        let saved_timing = std::mem::replace(&mut self.title_timing, timing);
        let converted = convert(self);

        self.title_timing = saved_timing;
        if let Some(saved) = saved {
            self.replace_title_attribute(saved);
        }

        converted
    }

    /// Puts `title` in the attribute table as the `title` attribute, and
    /// returns what was there.
    fn replace_title_attribute(&mut self, title: Option<AttributeValue>) -> Option<AttributeValue> {
        let previous = self.attribute_values.get("title").cloned();

        match title {
            Some(title) => {
                self.attribute_values.insert("title".to_owned(), title);
            }
            None if previous.is_some() => {
                self.attribute_values.remove("title");
            }
            None => {}
        }

        previous
    }

    /// Gives the AsciiDoc table cell about to be parsed the `title` attribute
    /// of the enclosing document, which is still set where Asciidoctor parses
    /// the cell even when the body no longer sees it (see [`TitleAttribute`]).
    /// The cell may not change an attribute it inherits, so this one is locked.
    ///
    /// Returns the enclosing document's state, for the caller to hand to
    /// [`leave_title_attribute`](Self::leave_title_attribute) when the cell
    /// ends. The caller restores the attribute itself and its lock, along with
    /// the rest of the enclosing document's.
    pub(crate) fn inherit_title_attribute(&mut self) -> TitleAttribute {
        if self.nested_document_depth == 0 {
            self.enclosing_title = self.set_value("title");
            self.enclosing_parse_title =
                self.with_title_timing(TitleTiming::Parse, |parser| parser.set_value("title"));
        }

        let enclosing = std::mem::take(&mut self.title_attribute);

        if !enclosing.changed_in_body
            && let Some(title) = enclosing.header.clone()
        {
            self.replace_title_attribute(Some(title));
            self.locked_attribute_names.insert("title".into());
        }

        enclosing
    }

    /// Called as an AsciiDoc table cell ends, with what
    /// [`inherit_title_attribute`](Self::inherit_title_attribute) returned.
    pub(crate) fn leave_title_attribute(&mut self, enclosing: TitleAttribute) {
        self.title_attribute = enclosing;
    }

    /// Called as an AsciiDoc table cell's nested document begins, before the
    /// cell changes any attribute, to keep the outermost document's `reftext`
    /// for [`document_reftext`](Self::document_reftext) to give out. A cell
    /// nested in another one changes nothing.
    pub(crate) fn enter_nested_document(&mut self) {
        self.enclosing_reftext = self.document_reftext();
        self.nested_document_depth += 1;
    }

    /// Called from [`Header::parse()`] with the document's ID, once its header
    /// has been parsed. The nested document of an AsciiDoc table cell keeps the
    /// text its header gives it, so it is not recorded.
    ///
    /// [`Header::parse()`]: crate::document::Header::parse
    pub(crate) fn set_document_id(&mut self, id: &str) {
        if self.nested_document_depth == 0 {
            self.document_id = Some((id.to_owned(), self.document_reftext()));
        }
    }

    /// Whether `target` is the outermost document's ID, and a reference to it
    /// written here shows other text than the catalog holds.
    ///
    /// The catalog holds the reference text that the header gave the document:
    /// its `reftext` or, failing that, its title. Asciidoctor reads the
    /// attributes each time it converts a reference (`Document#xreftext`), so
    /// an entry in the body that changes the `reftext` changes what is shown
    /// below it, and so does the `title` attribute wherever it is set.
    pub(crate) fn document_reftext_has_changed(&self, target: &str) -> bool {
        self.document_id
            .as_ref()
            .is_some_and(|(id, header_reftext)| {
                if id != target {
                    return false;
                }

                let reftext = self.document_reftext();

                *header_reftext != reftext
                    || (reftext.is_none() && self.document_title_attribute().is_some())
            })
    }

    /// Hides the title of the enclosing document from the AsciiDoc table cell
    /// about to be parsed.
    ///
    /// A cell's nested document does not inherit the `doctitle` attribute,
    /// unlike other attributes: Asciidoctor removes it from the enclosing
    /// document while it builds the cell's document, so that the cell has a
    /// title only if it declares one. The attribute is removed and unlocked
    /// here, so the cell's header may set its own.
    ///
    /// A `doctitle` that the API closed to the document is the exception. In
    /// Asciidoctor it is an attribute override, which the cell inherits as
    /// the API gave it: a value stays, and an unset or empty one starts the
    /// cell unset or empty again, whatever title the enclosing document's
    /// title line has assigned since (see
    /// [`assign_doctitle`](Self::assign_doctitle)). It stays locked in the
    /// cell either way.
    ///
    /// The caller restores the attribute and its lock, along with the rest of
    /// the enclosing document's attributes, when the cell ends.
    pub(crate) fn hide_document_title(&mut self) {
        let set_by_api = self
            .baseline_attribute_values
            .get("doctitle")
            .filter(|value| value.modification_context == ModificationContext::ApiOnly)
            .cloned();

        match set_by_api {
            Some(api_value) => {
                self.attribute_values
                    .insert("doctitle".to_owned(), api_value);
            }
            None => {
                self.locked_attribute_names.remove("doctitle");
                self.attribute_values.remove("doctitle");
            }
        }
    }

    /// Called as an AsciiDoc table cell's nested document begins, to hide its
    /// title unless the cell itself shows it. The cell does not inherit the
    /// `showtitle` and `notitle` attributes of the enclosing document, however
    /// they were set there. It starts, as any embedded document does in
    /// Asciidoctor, with `notitle` set.
    ///
    /// The caller restores the enclosing document's attributes when the cell
    /// ends.
    pub(crate) fn reset_title_visibility(&mut self) {
        self.attribute_values.remove("showtitle");
        self.attribute_values.insert(
            "notitle".to_owned(),
            AttributeValue {
                modification_context: ModificationContext::Anywhere,
                silent_when_locked: false,
                value: InterpretedValue::Set,
            },
        );
    }

    /// Called from [`Header::parse()`] for a value that is derived from parsing
    /// the header (except for attribute lines).
    ///
    /// [`Header::parse()`]: crate::document::Header::parse
    pub(crate) fn set_attribute_by_value_from_header<N: AsRef<str>, V: AsRef<str>>(
        &mut self,
        name: N,
        value: V,
    ) {
        let attr_name = remap_attr_name(name);

        // Inside an AsciiDoc table cell, the cell's header doesn't change an
        // attribute that the cell already holds from the enclosing document or
        // the API (which is locked for the cell). The lock set is empty outside
        // a cell.
        if self.locked_attribute_names.contains(attr_name.as_str()) {
            return;
        }

        let attribute_value = AttributeValue {
            modification_context: ModificationContext::Anywhere,
            silent_when_locked: false,
            value: InterpretedValue::Value(value.as_ref().to_owned()),
        };

        self.reset_counter(&attr_name);
        self.attribute_values.insert(attr_name, attribute_value);
    }

    /// Called from [`Header::parse()`] for a value that the author line or the
    /// revision line gives the attribute `name`. Returns whether the value was
    /// stored.
    ///
    /// As in Asciidoctor (`doc_attrs[key] = … unless doc_attrs.key? key`), the
    /// line supplies the value only when the attribute is not set, whether by
    /// an entry above the line, through the API, or (in an AsciiDoc table cell)
    /// by the enclosing document.
    ///
    /// An attribute that the API unset is not set, so the line does supply
    /// its value. Any lock stays in place, though, so an entry in the document
    /// still can't change it.
    ///
    /// [`Header::parse()`]: crate::document::Header::parse
    pub(crate) fn set_attribute_from_header_line(&mut self, name: &str, value: &str) -> bool {
        if self.is_attribute_set(name) {
            return false;
        }

        self.assign_past_lock(name, InterpretedValue::Value(value.to_owned()));
        true
    }

    /// Assigns the `authorcount` attribute, as the author line and the end of
    /// the document header do (see [`Header::parse()`]).
    ///
    /// Asciidoctor assigns the count straight into the document's attributes
    /// (`doc_attrs['authorcount'] = …`), past every lock, so this is not
    /// rejected by one either: neither a value set through the API nor one
    /// that the header of an AsciiDoc table cell inherits keeps the count from
    /// changing. Only the value changes, though: an attribute that the API
    /// locked stays locked, so the body of the document still cannot assign
    /// it.
    ///
    /// [`Header::parse()`]: crate::document::Header::parse
    pub(crate) fn assign_authorcount(&mut self, count: usize) {
        let value = InterpretedValue::Value(count.to_string());

        self.reset_counter("authorcount");

        if let Some(existing) = self.attribute_values.get_mut("authorcount") {
            existing.value = value;
        } else {
            self.attribute_values.insert(
                "authorcount".to_owned(),
                AttributeValue {
                    modification_context: ModificationContext::Anywhere,
                    silent_when_locked: false,
                    value,
                },
            );
        }
    }

    /// Called from [`Header::parse()`] to assign the `doctitle` attribute a
    /// value that the header itself derives: the title of a `= Title` line,
    /// or the `title` attribute's value at the end of a header that has no
    /// title line and leaves `doctitle` unset.
    ///
    /// The assignment is the processor's own, not an attribute entry's, so no
    /// lock stops it: Asciidoctor writes the attribute directly
    /// (`doc_attrs['doctitle'] = …`), whether or not it is locked. Nor does
    /// the assignment lift a lock. A `doctitle` that the API left unset or
    /// empty, and closed to the document, takes the derived value and stays
    /// closed, so an entry for it further down is still rejected.
    ///
    /// [`Header::parse()`]: crate::document::Header::parse
    pub(crate) fn assign_doctitle(&mut self, value: InterpretedValue) {
        self.assign_past_lock("doctitle", value);
    }

    /// Called from [`Header::parse()`] for a value that the block metadata
    /// above the document title gives the document's `reftext` or `role`
    /// attribute.
    ///
    /// As in [`assign_doctitle`](Self::assign_doctitle), no lock stops the
    /// assignment, and it lifts none: Asciidoctor writes the attribute
    /// directly (`doc_attrs['reftext'] = …`). So the header of an AsciiDoc
    /// table cell gives the cell's document its own value here, although the
    /// value it inherits from the enclosing document keeps a `:reftext:` entry
    /// from changing it.
    ///
    /// [`Header::parse()`]: crate::document::Header::parse
    pub(crate) fn assign_title_metadata(&mut self, name: &str, value: String) {
        self.assign_past_lock(name, InterpretedValue::Value(value));
    }

    /// Assigns an attribute whether or not it is locked, and leaves any lock in
    /// place.
    ///
    /// Asciidoctor writes the attributes it derives at the end of the header
    /// this way as well, those that describe the authors among them.
    pub(crate) fn assign_past_lock(&mut self, name: &str, value: InterpretedValue) {
        let (modification_context, silent_when_locked) = self
            .attribute_values
            .get(name)
            .map_or((ModificationContext::Anywhere, false), |existing| {
                (existing.modification_context, existing.silent_when_locked)
            });

        self.reset_counter(name);

        self.attribute_values.insert(
            name.to_owned(),
            AttributeValue {
                modification_context,
                silent_when_locked,
                value,
            },
        );
    }

    /// Called from [`Header::parse()`] for a value that is derived from a
    /// block attribute above the document title (e.g. `[separator=::]` sets
    /// `title-separator`) and that has a direct document-attribute-entry
    /// equivalent.
    ///
    /// Unlike [`set_attribute_by_value_from_header()`](Self::set_attribute_by_value_from_header),
    /// this applies the same modification-context lock check that an
    /// ordinary `:title-separator:` header entry goes through (see
    /// [`set_attribute_from_header()`](Self::set_attribute_from_header)), so
    /// an attribute locked via the API
    /// ([`ApiOnly`](ModificationContext::ApiOnly) or
    /// [`ApiOrDocumentBody`](ModificationContext::ApiOrDocumentBody)) is not
    /// silently overwritten just because the equivalent value arrived via
    /// block-attribute syntax rather than an attribute entry. The write is
    /// dropped silently on a lock: this path has no attribute span to attach
    /// an `AttributeValueIsLocked` warning to.
    ///
    /// [`Header::parse()`]: crate::document::Header::parse
    pub(crate) fn set_attribute_by_value_from_header_checked<N: AsRef<str>, V: AsRef<str>>(
        &mut self,
        name: N,
        value: V,
    ) {
        let attr_name = remap_attr_name(name);

        if let Some(existing_attr) = self.effective_attribute(&attr_name)
            && (existing_attr.modification_context == ModificationContext::ApiOnly
                || existing_attr.modification_context == ModificationContext::ApiOrDocumentBody)
        {
            return;
        }

        self.set_attribute_by_value_from_header(attr_name, value);
    }

    /// Gives `iconsdir` its default, `{imagesdir}/icons`, if the API sets
    /// `imagesdir` but not `iconsdir`. If it sets neither, the built-in default
    /// ([`DEFAULT_ICONSDIR`]) applies.
    ///
    /// Asciidoctor computes this default once, before it reads the document, so
    /// an `:imagesdir:` entry in the document doesn't change it. Called at the
    /// start of each parse.
    ///
    /// [`DEFAULT_ICONSDIR`]: super::built_in_attrs::DEFAULT_ICONSDIR
    fn apply_iconsdir_default(&mut self) {
        let existing = self.attribute_values.get("iconsdir");
        if existing.is_some_and(|iconsdir| iconsdir.value != InterpretedValue::Unset) {
            return;
        }

        let Some(imagesdir) = self.attribute_values.get("imagesdir") else {
            return;
        };

        let value = match &imagesdir.value {
            InterpretedValue::Value(dir) => format!("{dir}/icons"),
            InterpretedValue::Set => "/icons".to_owned(),
            InterpretedValue::Unset => return,
        };

        // An API unset of `iconsdir` still locks it, if it did.
        let modification_context = existing.map_or(ModificationContext::Anywhere, |iconsdir| {
            iconsdir.modification_context
        });

        self.attribute_values.insert(
            "iconsdir".to_owned(),
            AttributeValue {
                modification_context,
                silent_when_locked: false,
                value: InterpretedValue::Value(value),
            },
        );
    }

    /// Sets the attributes that Asciidoctor derives from others once the
    /// header is parsed (`Document#save_attributes`), so that the body can
    /// refer to them:
    ///
    /// * `icontype` is the value of `icons`, if that names an image type (that
    ///   is, anything but `font` and `image`) and `icontype` isn't set. `icons`
    ///   is then empty, as it is if its value is `image`.
    /// * `toc-placement`, `toc-position` and `toc-class` follow from the
    ///   resolved placement of the table of contents ([`TocMode`]). `toc` is
    ///   then empty and `toc2` unset. (A bare `:toc:` reads as its default,
    ///   `auto`.)
    pub(crate) fn derive_attributes_from_header(&mut self) {
        if !self.is_attribute_set("icontype")
            && let InterpretedValue::Value(icons) = self.attribute_value_as_given("icons")
            && !matches!(icons.as_str(), "" | "font")
        {
            self.derive_attribute("icons", "", ModificationContext::Anywhere);

            if icons != "image" {
                self.derive_attribute("icontype", icons, ModificationContext::Anywhere);
            }
        }

        // `toc-placement` and `toc-position` are fully derived, so they replace
        // any value that the document gave them. `toc-class` only has a
        // default (`toc2`, for a table of contents at a side).
        let mode = TocMode::from_parser(self);

        let Some(placement) = mode.derived_toc_placement() else {
            return;
        };

        // The position that `toc` or `toc2` names is in `toc-position` from
        // here on. A bare `:toc:` names none, and keeps its default value.
        if mode != TocMode::Auto || self.attribute_value_as_given("toc") != InterpretedValue::Set {
            self.derive_attribute("toc", "", ModificationContext::ApiOrHeader);
        }

        if let Some(toc2) = self.attribute_values.get_mut("toc2") {
            toc2.value = InterpretedValue::Unset;
        }

        self.derive_attribute("toc-placement", placement, ModificationContext::ApiOrHeader);

        if let Some(position) = mode.derived_toc_position() {
            self.derive_attribute("toc-position", position, ModificationContext::ApiOrHeader);
        } else {
            self.attribute_values.remove("toc-position");
        }

        if let Some(class) = mode.derived_toc_class()
            && !self.is_attribute_set("toc-class")
        {
            self.derive_attribute("toc-class", class, ModificationContext::ApiOrHeader);
        }
    }

    /// Stores a derived attribute, whether or not the document may set it. It
    /// is as open to change as the attribute it replaces; one that has no
    /// definition yet gets `modification_context`.
    fn derive_attribute<V: Into<String>>(
        &mut self,
        name: &str,
        value: V,
        modification_context: ModificationContext,
    ) {
        let modification_context = self
            .effective_attribute(name)
            .map_or(modification_context, |existing| {
                existing.modification_context
            });

        self.attribute_values.insert(
            name.to_owned(),
            AttributeValue {
                modification_context,
                silent_when_locked: false,
                value: InterpretedValue::Value(value.into()),
            },
        );
    }

    /// Called while parsing a block (see [`Block::parse_with_outcome()`]) to
    /// accept or reject an attribute value from a document (body) attribute.
    /// Returns whether the value was stored.
    ///
    /// [`Block::parse_with_outcome()`]: crate::blocks::Block::parse_with_outcome
    pub(crate) fn set_attribute_from_body<'src>(
        &mut self,
        attr: &Attribute<'src>,
        warnings: &mut Vec<Warning<'src>>,
    ) -> bool {
        let attr_name = remap_attr_name(attr.name().data());

        // The derived backend-family namespace is a read-only synthesized
        // intrinsic; a document must not write any of it (see
        // [`is_reserved_derived_attr`]).
        if is_reserved_derived_attr(&attr_name) {
            return false;
        }

        // An attribute inherited from the parent document of an AsciiDoc table
        // cell is locked for the duration of that cell: a body assignment to it
        // is silently ignored (no warning), matching Asciidoctor.
        if self.locked_attribute_names.contains(attr_name.as_str()) {
            return false;
        }

        // Verify that we have permission to overwrite any existing attribute
        // value, considering both a per-parser entry and the shared built-in
        // default it would shadow, and the lock on the inactive `safe-mode-*`
        // flags.
        if let Some(existing_attr) = self.effective_attribute_for_write(&attr_name)
            && (existing_attr.modification_context != ModificationContext::Anywhere
                && existing_attr.modification_context != ModificationContext::ApiOrDocumentBody)
        {
            // A silently-locked intrinsic rejects the write without recording a
            // warning (see `AttributeValue::silent_when_locked`).
            if !existing_attr.silent_when_locked {
                warnings.push(Warning::new(
                    attr.span(),
                    WarningKind::AttributeValueIsLocked { name: attr_name },
                ));
            }
            return false;
        }

        let mut value = attr.value().clone();

        // A relative `leveloffset` (`+N` / `-N`) accumulates on top of the
        // offset already in effect; resolve it to an absolute value so the
        // stored attribute is always a plain integer, and warn if the result is
        // so extreme that no heading could ever land in the valid level range.
        if attr_name == "leveloffset" {
            value = self.resolve_leveloffset_and_warn(attr, value, warnings);
        }

        // Cap the resolved value at `max-attribute-value-size` bytes (a no-op
        // unless that limit is in force — by default, in every mode but
        // Unsafe).
        value = self.limit_attribute_value_size(value);

        // `notitle` and `showtitle` are inverse spellings of one title-
        // visibility toggle; keep the partner in sync (see
        // [`apply_title_visibility_linkage`](Self::apply_title_visibility_linkage)).
        // A document body entry must not use the linkage to route around a
        // lock on the partner spelling, so the lock is enforced here. A
        // locked `showtitle` also vetoes a conflicting `notitle` entry
        // outright (see the method doc), so the write is dropped entirely in
        // that case.
        if !self.apply_title_visibility_linkage(
            &attr_name,
            &value,
            ModificationContext::Anywhere,
            false,
            Some(DocumentWriteScope::Body),
        ) {
            return false;
        }

        let attribute_value = AttributeValue {
            modification_context: ModificationContext::Anywhere,
            silent_when_locked: false,
            value,
        };

        // Section numbering reads a cached `sectnumlevels` depth, so an
        // assignment refreshes it wherever it appears. In the body, as in
        // Asciidoctor, the new depth governs every section after it (a header
        // value is cached by [`Document::parse`](crate::Document) once the
        // header ends). In an AsciiDoc table cell (a nested document), the
        // leading attribute lines act as the cell's own header; the enclosing
        // cell parse saves and restores the field, keeping the change scoped
        // to the cell.
        let refresh_sectnumlevels = attr_name == "sectnumlevels";

        if attr_name == "title" {
            self.title_attribute.changed_in_body = true;
        }

        // An explicit assignment supersedes (and resets) any counter of the
        // same name. This is what lets `:!name:` reset a counter.
        self.reset_counter(&attr_name);

        // The derived `backend-html5-doctype-*` attribute tracks `doctype`
        // automatically (it is synthesized on lookup), so no refresh is needed.
        self.record_attribute_content(&attr_name, attr);
        self.attribute_values.insert(attr_name, attribute_value);

        if refresh_sectnumlevels {
            self.sectnumlevels = self.resolve_sectnumlevels();
        }

        true
    }

    /// Resolves the `sectnumlevels` depth from the current attribute state:
    /// the deepest section level whose heading shows its number.
    ///
    /// Asciidoctor's HTML converter compares a heading's level against
    /// `(attrs['sectnumlevels'] || 3).to_i` (`convert_section` and
    /// `convert_outline` in `lib/asciidoctor/converter/html5.rb`), so a set
    /// value is coerced as Ruby's `String#to_i` would: its leading integer,
    /// after any leading whitespace (`2abc` and ` 2` read as 2), or 0 when it
    /// has none (an empty value, or `abc`). A negative value is kept as it is,
    /// and like 0 shows no number at any section level this crate numbers; in
    /// Asciidoctor the two differ only for a book part's heading, which 0 still
    /// numbers when `partnums` is set. Only an unset attribute falls back to
    /// the default of 3.
    pub(crate) fn resolve_sectnumlevels(&self) -> i64 {
        match &*self.attribute_value("sectnumlevels") {
            InterpretedValue::Value(value) => super::preprocessor::ruby_to_i(value),
            InterpretedValue::Set => 0,
            InterpretedValue::Unset => 3,
        }
    }

    /// Removes the `title` attribute once the header has been parsed (and the
    /// document title derived from it), so the body does not see it.
    ///
    /// Mirrors Asciidoctor's `Document#content`, which deletes `title` before
    /// it converts the body ("per AsciiDoc-spec, remove the title before
    /// converting the body"), so a `{title}` reference in body text is
    /// unresolved unless the body assigns `title` itself. An API-locked
    /// `title` is deleted all the same, but stays locked: its entry becomes an
    /// unset tombstone with the same modification context.
    ///
    /// The value is kept for what Asciidoctor works out while it parses the
    /// body (see [`TitleAttribute`]).
    pub(crate) fn remove_title_attribute(&mut self) {
        self.title_attribute = TitleAttribute {
            header: self
                .attribute_values
                .get("title")
                .filter(|title| title.value != InterpretedValue::Unset)
                .cloned(),
            changed_in_body: false,
        };

        let Some(entry) = self.attribute_values.get_mut("title") else {
            return;
        };

        if entry.modification_context == ModificationContext::ApiOnly {
            entry.value = InterpretedValue::Unset;
        } else {
            self.attribute_values.remove("title");
        }
    }

    /// Unlocks each *flexible* document attribute ([`FLEXIBLE_ATTRIBUTES`],
    /// currently just `sectnums`) that was supplied *set* through the API, so a
    /// later document-body assignment may still toggle it.
    ///
    /// Mirrors the flexible-attribute unfreeze at the end of Asciidoctor's
    /// `save_attributes` (run by `finalize_header`, after the header is parsed
    /// and before the body): an API attribute override whose value is *truthy*
    /// is dropped from the locked overrides, while one whose value is an
    /// [unset] (from `numbered!` / `sectnums!`) is kept locked. That asymmetry
    /// is exactly what lets an API-*enabled* `numbered` still be toggled off by
    /// a body `:numbered!:`, while an API-*disabled* `numbered!` stays
    /// permanently unnumbered even across a later `:numbered:`.
    ///
    /// Called once, for the top-level document only — Asciidoctor guards the
    /// unfreeze with `unless @parent_document`, and an AsciiDoc table cell
    /// never reaches this path. This must *not* recapture the attribute
    /// baseline: the unlock is a per-parse effect, so a `Parser` reused across
    /// documents re-derives it from the still-locked API override each time.
    ///
    /// [unset]: https://docs.asciidoctor.org/asciidoc/latest/attributes/unset-attributes/
    pub(crate) fn unlock_flexible_attributes(&mut self) {
        for name in FLEXIBLE_ATTRIBUTES {
            // Only an API-set (`ApiOnly`, i.e. locked) override with a value
            // that is not an explicit unset is unfrozen; everything else is
            // left exactly as it stands.
            if let Some(existing) = self.attribute_values.get(name)
                && existing.modification_context == ModificationContext::ApiOnly
                && existing.value != InterpretedValue::Unset
            {
                let unlocked = AttributeValue {
                    modification_context: ModificationContext::Anywhere,
                    silent_when_locked: false,
                    ..existing.clone()
                };

                self.attribute_values.insert(name.to_string(), unlocked);
            }
        }
    }

    /// Advances the ordinal of a section whose number has `depth` components
    /// among its siblings, and returns it.
    pub(crate) fn assign_section_ordinal(&mut self, depth: usize) -> usize {
        let ordinals = self.section_ordinals();
        ordinals.assign_next_number(depth);
        ordinals.components.last().copied().unwrap_or_default()
    }

    /// Counts an appendix that is nested in another section, and returns its
    /// ordinal among all appendices. The numbering of the sections in the
    /// latest level-1 appendix is unaffected.
    pub(crate) fn count_nested_appendix(&mut self) -> usize {
        let components = &mut self.last_appendix_section_number.components;

        match components.first_mut() {
            Some(ordinal) => {
                *ordinal += 1;
                *ordinal
            }
            None => {
                components.push(1);
                1
            }
        }
    }

    /// Records that a section whose number would have `depth` components does
    /// not advance its siblings' ordinal: one that is not numbered, or a
    /// chapter, which takes its numeral from the `chapter-number` counter
    /// instead.
    ///
    /// The counter at `depth` keeps the previous sibling's value; the
    /// components below it are dropped, so the section's own subsections start
    /// again at `1`. Mirrors Asciidoctor's per-parent `next_section_ordinal`,
    /// which only such a section leaves alone.
    pub(crate) fn skip_section_number(&mut self, depth: usize) {
        let ordinals = self.section_ordinals();
        ordinals.components.truncate(depth);
        ordinals.components.resize(depth, 0);
    }

    /// The ordinals of the sections enclosing the one being parsed, one per
    /// component of its number: the most recent sibling's at each depth.
    /// Inside an appendix, they are the appendix's own.
    fn section_ordinals(&mut self) -> &mut SectionNumber {
        match self.topmost_section_type {
            SectionType::Appendix => &mut self.last_appendix_section_number,

            // `topmost_section_type` is only ever `Normal` or `Appendix`: a
            // discrete heading never becomes the topmost section type (see
            // `SectionBlock::parse`). `Discrete` therefore cannot reach this
            // point, so it is folded in with `Normal` rather than carried as a
            // separate, untestable arm.
            SectionType::Normal | SectionType::Discrete => &mut self.last_section_number,
        }
    }

    /// Resolves a [counter] of the given `name`, advancing it to the next value
    /// in its sequence and returning that value.
    ///
    /// A counter is a specialized document attribute: its value is stored as
    /// (and read back from) the attribute of the same name, so a later
    /// `{name}` reference shows the current value and an attribute assignment
    /// such as `:!name:` resets it. Each resolution advances the counter:
    ///
    /// * an integer value is incremented (`1` -> `2`);
    /// * any other value is advanced like Ruby's `String#succ` (`a` -> `b`, `z`
    ///   -> `aa`, `Az` -> `Ba`), matching Asciidoctor.
    ///
    /// `seed` (from the `{counter:name:seed}` form) supplies the first value,
    /// but only when the counter is currently unset; otherwise it is ignored.
    /// With no seed the sequence starts at `1`.
    ///
    /// This mirrors Asciidoctor's `Document#counter`.
    ///
    /// [counter]: https://docs.asciidoctor.org/asciidoc/latest/attributes/counters/
    pub(crate) fn counter(&self, name: &str, seed: Option<&str>) -> String {
        self.counter_impl(name, seed, false)
    }

    /// Like [`counter`](Self::counter), but the advanced value stays readable
    /// as the attribute of the same name even when that attribute is
    /// *locked* (API-set or a locked built-in). This is the captioning
    /// counter, used for the `<context>-number` of a numbered block.
    ///
    /// Mirrors Asciidoctor's `increment_and_store_counter`: it too advances a
    /// locked counter, and its block attribute entry is replayed onto the
    /// document attributes during conversion, so a locked `example-number`
    /// reads back as its latest counter value (unlike a plain inline
    /// `{counter:…}`, which leaves the locked value in place).
    pub(crate) fn counter_for_caption(&self, name: &str, seed: Option<&str>) -> String {
        self.counter_impl(name, seed, true)
    }

    /// Advances the `name` counter and returns its new value. `seed` supplies
    /// the starting value when the counter has no current value to advance
    /// from.
    ///
    /// A counter reads the current value to produce (and display) the next one.
    /// For an unlocked attribute the advanced value is stored in the readable
    /// [`counter_values`](Self::counter_values) overlay, so a later reference
    /// reads it. For a *locked* attribute — one set via the API, or a locked
    /// built-in such as `max-include-depth` — the write path depends on the
    /// caller:
    ///
    /// * `commit_when_locked` (the captioning counter): the value is stored in
    ///   the readable overlay anyway, matching Asciidoctor's
    ///   `increment_and_store_counter`, whose block attribute entry is replayed
    ///   onto the document attributes during conversion.
    /// * otherwise (an inline `{counter:…}` / `{counter2:…}` directive): the
    ///   running value is kept in the private
    ///   [`locked_counter_values`](Self::locked_counter_values) map instead, so
    ///   the sequence still advances across repeated references while a plain
    ///   reference to the attribute continues to read the locked value. This
    ///   mirrors Asciidoctor's `Document#counter`, which advances `@counters`
    ///   but leaves `@attributes` untouched while the attribute is
    ///   `attribute_locked?`.
    fn counter_impl(&self, name: &str, seed: Option<&str>, commit_when_locked: bool) -> String {
        let use_private_state = !commit_when_locked && self.attribute_is_locked(name);
        self.advance_counter(name, seed, use_private_state)
    }

    /// Advances the `name` counter as [`counter`](Self::counter) does, but
    /// keeps the running value in the private
    /// [`locked_counter_values`](Self::locked_counter_values) map whether or not
    /// the attribute is locked, so the advanced value is never readable as the
    /// attribute.
    ///
    /// This is for a counter Asciidoctor advances while *parsing* (such as the
    /// `appendix-number` that letters each appendix). Asciidoctor restores the
    /// header attributes before it converts the body, so an attribute
    /// reference in body text never sees such a counter's value. An attribute
    /// entry for the same name still resets the sequence (see
    /// [`reset_counter`](Self::reset_counter)).
    pub(crate) fn private_counter(&self, name: &str, seed: Option<&str>) -> String {
        self.advance_counter(name, seed, true)
    }

    /// Forgets the running value of the `name` counter, for an explicit
    /// assignment to the attribute of the same name: the assignment supersedes
    /// (and resets) the counter.
    fn reset_counter(&self, name: &str) {
        self.counter_values.borrow_mut().remove(name);
        self.locked_counter_values.borrow_mut().remove(name);
    }

    fn advance_counter(&self, name: &str, seed: Option<&str>, use_private_state: bool) -> String {
        // The value to advance from: the private running state first (only
        // populated when it is in use), otherwise the current readable value of
        // the attribute (which, for an unlocked counter, already reflects the
        // overlay). A character replacement attribute that nothing defined has
        // no value to advance from, though a reference to it does. Nor has an
        // attribute that was given empty, whatever default it then reads as.
        let current = if use_private_state {
            self.locked_counter_values.borrow().get(name).cloned()
        } else {
            None
        }
        .or_else(|| match &*self.attribute_value(name) {
            InterpretedValue::Value(current)
                if !current.is_empty()
                    && self.is_attribute_defined(name)
                    && !self.is_attribute_given_empty(name) =>
            {
                Some(current.clone())
            }
            _ => None,
        });

        let next = match current {
            Some(current) => next_counter_value(&current),
            // An empty seed (`{counter:name:}`) is still a seed, so the
            // counter starts at the empty string, as in Asciidoctor; the next
            // directive finds no value to advance and starts at `1`.
            None => match seed {
                Some(seed) => seed.to_string(),
                None => "1".to_string(),
            },
        };

        if use_private_state {
            self.locked_counter_values
                .borrow_mut()
                .insert(name.to_string(), next.clone());
        } else {
            self.counter_values
                .borrow_mut()
                .insert(name.to_string(), next.clone());
        }

        next
    }

    /// Reports whether `name` currently resolves to an attribute that is
    /// *locked* against modification by a counter: it has an effective value
    /// whose [`ModificationContext`] is
    /// [`ApiOnly`](ModificationContext::ApiOnly) — an API-set override or a
    /// locked built-in such as `max-include-depth` — or that is an inactive
    /// `safe-mode-*` flag (see
    /// [`effective_attribute_for_write`](Self::effective_attribute_for_write)),
    /// so a `{counter:…}` / `{counter2:…}` directive cannot define one any more
    /// than an attribute entry can.
    ///
    /// This mirrors Asciidoctor's `Document#attribute_locked?`, which is `true`
    /// exactly for an attribute supplied through the API (its
    /// `@attribute_overrides`). It is deliberately *narrower* than the
    /// write-permission check in
    /// [`set_attribute_from_body`](Self::set_attribute_from_body): a
    /// header-only attribute such as an unset `outfilesuffix`
    /// ([`ApiOrHeader`](ModificationContext::ApiOrHeader)) cannot be assigned
    /// from the body, yet a counter *may* advance it (matching Asciidoctor,
    /// where `{counter:outfilesuffix}` moves it while it is not API-locked).
    pub(crate) fn attribute_is_locked(&self, name: &str) -> bool {
        self.effective_attribute_for_write(name)
            .is_some_and(|a| a.modification_context == ModificationContext::ApiOnly)
    }

    /// Reports whether `name` currently resolves to an attribute that a write
    /// from `scope` is not permitted to change, for
    /// [`apply_title_visibility_linkage`](Self::apply_title_visibility_linkage)'s
    /// partner-lock check.
    ///
    /// Applies the exact blocking condition
    /// [`set_attribute_from_header`](Self::set_attribute_from_header) and
    /// [`set_attribute_from_body`](Self::set_attribute_from_body) apply to
    /// the attribute being assigned directly: a header write is blocked by
    /// [`ApiOnly`](ModificationContext::ApiOnly) or
    /// [`ApiOrDocumentBody`](ModificationContext::ApiOrDocumentBody) (the
    /// latter permits only the body), and a body write is blocked by
    /// [`ApiOnly`](ModificationContext::ApiOnly) or
    /// [`ApiOrHeader`](ModificationContext::ApiOrHeader) (the latter permits
    /// only the API or the header). Unlike
    /// [`attribute_is_locked`](Self::attribute_is_locked), this also treats a
    /// scope-mismatched `ApiOrHeader`/`ApiOrDocumentBody` value as locked, so
    /// a header entry cannot use the linkage to reach a body-only partner (or
    /// a body entry a header-only one).
    fn partner_write_is_locked(&self, name: &str, scope: DocumentWriteScope) -> bool {
        self.effective_attribute(name).is_some_and(|a| {
            let mc = a.modification_context;
            mc == ModificationContext::ApiOnly
                || match scope {
                    DocumentWriteScope::Header => mc == ModificationContext::ApiOrDocumentBody,
                    DocumentWriteScope::Body => mc == ModificationContext::ApiOrHeader,
                }
        })
    }
}

/// Reads a `leveloffset` value as an offset, the way Asciidoctor does: with
/// Ruby's `String#to_i` (see [`ruby_to_i`]), which takes the leading integer
/// after any leading whitespace and yields `0` when there is none. So `1abc`
/// reads as `1`, ` 1` as `1`, and `abc` or an empty value as `0`.
///
/// Ruby's integers are unbounded; a value beyond the range of `i32` saturates
/// to `i32::MIN`/`i32::MAX` (by sign) rather than wrapping or reading as `0`.
fn leveloffset_to_i32(value: &str) -> i32 {
    saturate_to_i32(ruby_to_i(value))
}

/// Narrows `value` to `i32`, saturating at `i32::MIN`/`i32::MAX`.
fn saturate_to_i32(value: i64) -> i32 {
    i32::try_from(value).unwrap_or(if value < 0 { i32::MIN } else { i32::MAX })
}

/// Whether a `leveloffset` of `offset` leaves at least one syntactic heading
/// level able to land inside the supported section-level range.
///
/// Syntactic heading levels run 0 (`=`) through 5 (`======`) and valid section
/// levels run 1 through 5, so an offset keeps some heading in range only while
/// it stays within `1 - 5 ..= 5 - 0`, i.e. `-4..=5`. Outside that window every
/// heading is clamped, so the offset can never place a heading at its intended
/// level.
fn leveloffset_admits_any_heading(offset: i32) -> bool {
    (-4..=5).contains(&offset)
}

/// Advances a counter value to the next value in its sequence, mirroring
/// Asciidoctor's `Helpers.nextval`.
///
/// A canonical integer string (one that round-trips through integer parsing,
/// e.g. `7` but not `07` or `+7`) is incremented numerically. Anything else is
/// advanced with [`string_succ`].
fn next_counter_value(current: &str) -> String {
    if let Ok(n) = current.parse::<i64>()
        && n.to_string() == current
    {
        // `saturating_add` keeps a counter that has somehow reached `i64::MAX`
        // pinned there rather than panicking (debug) or wrapping (release).
        return n.saturating_add(1).to_string();
    }

    string_succ(current)
}

/// Returns the successor of a string, mirroring Ruby's `String#succ` for the
/// ASCII cases that AsciiDoc counters can produce.
///
/// The right-most alphanumeric character is incremented within its own class
/// (digits, lowercase letters, uppercase letters), carrying leftward on
/// wrap-around (`9` -> `0`, `z` -> `a`, `Z` -> `A`) and prepending a fresh
/// leading character (`1`, `a`, or `A`) when the carry runs off the front
/// (`z` -> `aa`, `Zz` -> `AAa`). A string with no alphanumeric characters has
/// the code point of its last character incremented.
fn string_succ(current: &str) -> String {
    let chars: Vec<char> = current.chars().collect();

    // Without an alphanumeric to carry through, Ruby increments the code point
    // of the final character.
    if !chars.iter().any(char::is_ascii_alphanumeric) {
        let mut chars = chars;
        if let Some(last) = chars.last_mut() {
            *last = char::from_u32(*last as u32 + 1).unwrap_or(*last);
        }
        return chars.into_iter().collect();
    }

    // Walk right to left. `carrying` stays true while we are still looking for
    // (or carrying through) the alphanumeric run: trailing non-alphanumeric
    // characters are passed over unchanged, then the right-most alphanumeric is
    // incremented within its class and any wrap-around carries leftward to the
    // next alphanumeric. When the carry runs off the front, a fresh leading
    // character of the same class is prepended (`z` -> `aa`, `9` -> `10`).
    let mut out_rev: Vec<char> = Vec::with_capacity(chars.len() + 1);
    let mut carrying = true;
    let mut lead = '1';

    for &c in chars.iter().rev() {
        if carrying && c.is_ascii_alphanumeric() {
            // Increment within the character's class, carrying on wrap-around.
            // The arms are exhaustive over ASCII alphanumerics, so the
            // catch-all can only be `Z` (the one value not matched
            // above).
            let (next, carry) = match c {
                '0'..='8' | 'a'..='y' | 'A'..='Y' => ((c as u8 + 1) as char, false),
                '9' => ('0', true),
                'z' => ('a', true),
                _ => ('A', true),
            };
            out_rev.push(next);
            carrying = carry;

            // On a carry, remember the class of leading character to prepend if
            // the carry runs off the front; `next` is `0`, `a`, or `A` here.
            lead = match next {
                '0' => '1',
                'a' => 'a',
                _ => 'A',
            };
        } else {
            // Either the carry is spent, or this is a trailing non-alphanumeric
            // we pass over while still searching for the run to increment.
            out_rev.push(c);
        }
    }

    if carrying {
        out_rev.push(lead);
    }

    out_rev.into_iter().rev().collect()
}

/// Matches every character that Asciidoctor's `sanitize_attribute_name` strips
/// from an attribute name: anything that is not a [word character] (`\w`, i.e.
/// `\p{Word}`) or a hyphen. Mirrors Asciidoctor's `InvalidAttributeNameCharsRx`
/// (`/[^#{CC_WORD}-]/`).
///
/// [word character]: crate::internal::is_word_char
static INVALID_ATTR_NAME_CHARS: LazyLock<Regex> = LazyLock::new(|| {
    #[allow(clippy::unwrap_used)]
    Regex::new(r"[^\w-]").unwrap()
});

/// Returns the name that the attribute named `raw_attr_name`, as an attribute
/// entry writes it, is stored under.
pub(crate) fn remap_attr_name<N: AsRef<str>>(raw_attr_name: N) -> String {
    // Sanitize the name the way Asciidoctor's `sanitize_attribute_name` does:
    // drop every character that is not a word character or a hyphen, then
    // lower-case the result. This is what lets an attribute entry written as
    // `:Author Initials:` set the `authorinitials` attribute, `:Foo 3^ # -
    // Bar[:` set `foo3-bar`, and `:My frog:` set `myfrog`. Unicode word
    // characters are preserved, so `:café:` sets `café` and `:سمن:` sets `سمن`.
    //
    // The full Unicode case fold (Asciidoctor's `downcase`, not merely ASCII)
    // is what makes an attribute reference case-insensitive: an entry written
    // `:He-Man:` is reachable as `{he-man}` or `{HE-MAN}`. A reference is
    // folded through this same `to_lowercase()` before lookup (see
    // `AttributeReplacer` in `content::substitution_step`), so definition
    // and reference stay symmetric even when a fold expands a character
    // (e.g. `İ` -> `i` + combining dot): both sides land on the identical
    // key.
    let attr_name: String = INVALID_ATTR_NAME_CHARS
        .replace_all(raw_attr_name.as_ref(), "")
        .to_lowercase();

    // Some attribute names have aliases. Remap to the primary name.
    alias_attr_name(attr_name)
}

/// Document attributes that are *flexible*: an API-supplied *set* value is
/// unlocked once the header is parsed so the document body may still toggle it,
/// while an API-supplied [unset] stays locked (see
/// [`unlock_flexible_attributes`](Parser::unlock_flexible_attributes)). Mirrors
/// Asciidoctor's `FLEXIBLE_ATTRIBUTES` constant, currently just `sectnums` (the
/// primary name of the `numbered` alias).
///
/// [unset]: https://docs.asciidoctor.org/asciidoc/latest/attributes/unset-attributes/
const FLEXIBLE_ATTRIBUTES: [&str; 1] = ["sectnums"];

/// Remaps an attribute name that is a legacy alias to its primary name,
/// returning any other name unchanged.
///
/// `numbered` is a legacy alias for `sectnums`, and `hardbreaks` for
/// `hardbreaks-option`, so setting `numbered` sets `sectnums` (and `numbered!`
/// unsets it), and setting `hardbreaks` sets `hardbreaks-option`. Mirrors both
/// Asciidoctor's `Parser.store_attribute` (which renames a header/body
/// attribute entry before storing it) and its `Document#initialize` (which
/// renames the same two API-supplied attribute overrides: `attr_overrides`
/// `sectnums`/`hardbreaks-option` reassignment). Applying it on both paths is
/// what lets `-a hardbreaks` supplied through the API enable hard line breaks,
/// exactly as `:hardbreaks:` in the header does.
fn alias_attr_name(attr_name: String) -> String {
    match attr_name.as_str() {
        "hardbreaks" => "hardbreaks-option".to_string(),
        "numbered" => "sectnums".to_string(),
        _ => attr_name,
    }
}

/// Applies AsciiDoc's *soft-set* modifier to an intrinsic (API/CLI) attribute
/// value.
///
/// A single trailing `@` on an attribute value supplied via the API (or the
/// Asciidoctor CLI) marks the attribute as *soft set*: the effective value is
/// the string with the `@` removed, and the attribute becomes overridable by a
/// document `:name:` entry. That maps onto [`ModificationContext::Anywhere`].
///
/// When no trailing `@` is present the value and `modification_context` are
/// returned unchanged. Only one `@` is stripped, mirroring Ruby's `String#chop`
/// (so `foo@@` yields `foo@`), and a `@` that is not the final character (e.g.
/// `foo@bar`) is not a modifier and is left in place.
fn apply_soft_set_modifier(
    value: &str,
    modification_context: ModificationContext,
) -> (String, ModificationContext) {
    match value.strip_suffix('@') {
        Some(stripped) => (stripped.to_string(), ModificationContext::Anywhere),
        None => (value.to_string(), modification_context),
    }
}

/// Returns `true` if `name` is a derived backend-family attribute whose
/// assignment must be rejected *even while it is inactive*, because the flag it
/// would name can become active later in the same parse and the stored override
/// would then shadow the read-only intrinsic:
///
/// * The bare derived values `basebackend` / `filetype` — always resolved on
///   the fly from `backend` (see [`derived_backend_value`]), never stored.
/// * The doctype-keyed flags `backend-<b>-doctype-<d>` /
///   `basebackend-<bb>-doctype-<d>` — the `doctype` component shifts mid-parse
///   (e.g. an AsciiDoc table cell that resets, then changes, its doctype), so
///   an assignment to an inactive one (`backend-html5-doctype-article` while
///   the doctype is `book`) must not be stored where it could shadow the
///   intrinsic once the doctype switches.
///
/// The remaining flag names (`backend-<b>`, `basebackend-<bb>`, `filetype-<f>`,
/// and bare `doctype-<d>`) are deliberately **not** reserved: rejecting them
/// would swallow author-defined attributes such as `:backend-custom:` or
/// `:doctype-draft:` (used as `ifdef` flags), which Asciidoctor keeps. The
/// *active* one of these is still write-protected by the normal permission
/// check, since [`synthesized_attr`] resolves it to a locked intrinsic.
fn is_reserved_derived_attr(name: &str) -> bool {
    is_derived_backend_value(name)
        || ((name.starts_with("backend-") || name.starts_with("basebackend-"))
            && name.contains("-doctype-"))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::panic)]
    #![allow(clippy::unwrap_used)]

    use crate::{
        blocks::Block,
        inlines::{Anchor, Callout, Footnote, Image, IndexTerm, Ref, Stem, Styled, Ui, UiKind},
        parser::{
            CharacterReplacementType, InlineRenderer, IntrinsicAttributeOptions, SpecialCharacter,
            XrefRenderParams,
        },
        tests::prelude::*,
    };

    #[test]
    fn default_is_unset() {
        let p = Parser::default();
        assert_eq!(p.attribute_value("foo"), InterpretedValue::Unset);
    }

    #[test]
    fn new_matches_default() {
        // `Parser::new()` is a discoverability alias for `Parser::default()`.
        let p = Parser::new();
        assert_eq!(p.attribute_value("foo"), InterpretedValue::Unset);
        assert_eq!(p.safe_mode(), Parser::default().safe_mode());
    }

    mod apply_substitutions {
        use crate::{
            content::{SubstitutionGroup, SubstitutionStep},
            parser::ModificationContext,
            tests::prelude::*,
        };

        #[test]
        fn character_replacements_only() {
            // The byline use case: a converter runs just the
            // character-replacements step over an author name, so `O'Brien`
            // gets a typographic apostrophe and `(C)` becomes the copyright
            // sign, without any other substitution altering the string.
            let parser = Parser::default();
            let group = SubstitutionGroup::Custom(vec![SubstitutionStep::CharacterReplacements]);

            assert_eq!(
                parser.apply_substitutions("O'Brien (C)", &group),
                "O&#8217;Brien &#169;"
            );
        }

        #[test]
        fn character_replacements_leave_markup_untouched() {
            // Only the replacements step runs, so `*bold*` and `<` are passed
            // through verbatim — neither the quotes nor the special-characters
            // step fires.
            let parser = Parser::default();
            let group = SubstitutionGroup::Custom(vec![SubstitutionStep::CharacterReplacements]);

            assert_eq!(
                parser.apply_substitutions("*bold* < (TM)", &group),
                "*bold* < &#8482;"
            );
        }

        #[test]
        fn header_group_matches_byline_subs() {
            // The `Header` group applies special characters and attribute
            // references but not quotes, matching Asciidoctor's header subs.
            let parser = Parser::default();

            assert_eq!(
                parser.apply_substitutions("*Ed* <a & b>", &SubstitutionGroup::Header),
                "*Ed* &lt;a &amp; b&gt;"
            );
        }

        #[test]
        fn attribute_references_resolve_against_parser_state() {
            // A `{name}` reference resolves against the parser's current
            // attribute state, so the caller can seed values via the builder.
            let parser = Parser::default().with_intrinsic_attribute(
                "author",
                "Kismet",
                ModificationContext::Anywhere,
            );

            let group = SubstitutionGroup::Custom(vec![SubstitutionStep::AttributeReferences]);

            assert_eq!(
                parser.apply_substitutions("by {author}", &group),
                "by Kismet"
            );
        }

        #[test]
        fn normal_group_runs_full_pipeline() {
            // A named group runs its whole step sequence: `Normal` turns
            // `*word*` into a `<strong>` span and escapes `<`.
            let parser = Parser::default();

            assert_eq!(
                parser.apply_substitutions("*word* <x>", &SubstitutionGroup::Normal),
                "<strong>word</strong> &lt;x&gt;"
            );
        }

        #[test]
        fn none_group_is_a_no_op() {
            // The `None` group applies no substitutions, returning the input
            // unchanged.
            let parser = Parser::default();

            assert_eq!(
                parser.apply_substitutions("*word* <x> (C)", &SubstitutionGroup::None),
                "*word* <x> (C)"
            );
        }
    }

    mod attribute_state_between_parses {
        use crate::tests::prelude::*;

        #[test]
        fn discovered_header_attribute_does_not_leak() {
            let mut parser = Parser::default();

            // The first document defines `foo`; it is inspectable on the parser
            // once that parse returns.
            let _ = parser.parse(":foo: bar\n\nText.\n");
            assert_eq!(
                parser.attribute_value("foo"),
                InterpretedValue::Value("bar")
            );

            // A second document that never defines `foo` must not observe the
            // first document's assignment.
            let _ = parser.parse("Text.\n");
            assert_eq!(parser.attribute_value("foo"), InterpretedValue::Unset);
        }

        #[test]
        fn discovered_body_attribute_does_not_leak() {
            let mut parser = Parser::default();

            // A body (not header) assignment leaks the same way a header one
            // would if the baseline were not restored.
            let _ = parser.parse("First.\n\n:mode: fast\n\nSecond.\n");
            assert_eq!(
                parser.attribute_value("mode"),
                InterpretedValue::Value("fast")
            );

            let _ = parser.parse("Text.\n");
            assert_eq!(parser.attribute_value("mode"), InterpretedValue::Unset);
        }

        #[test]
        fn configured_baseline_is_restored_each_parse() {
            let mut parser = Parser::default().with_intrinsic_attribute(
                "site",
                "prod",
                ModificationContext::Anywhere,
            );

            // The first document overrides the API-configured value in its
            // body.
            let _ = parser.parse(":site: dev\n\nText.\n");
            assert_eq!(
                parser.attribute_value("site"),
                InterpretedValue::Value("dev")
            );

            // The next parse begins from the configured baseline, not the
            // previous document's override.
            let _ = parser.parse("Text.\n");
            assert_eq!(
                parser.attribute_value("site"),
                InterpretedValue::Value("prod")
            );
        }

        #[test]
        fn reconfiguring_between_parses_updates_baseline() {
            let mut parser = Parser::default();

            let _ = parser.parse("Text.\n");
            assert_eq!(parser.attribute_value("env"), InterpretedValue::Unset);

            // A builder call between parses re-establishes the baseline for
            // every subsequent parse.
            parser = parser.with_intrinsic_attribute("env", "ci", ModificationContext::Anywhere);

            let _ = parser.parse("Text.\n");
            assert_eq!(parser.attribute_value("env"), InterpretedValue::Value("ci"));
        }

        #[test]
        fn leaked_attribute_does_not_affect_rendered_output() {
            let mut parser = Parser::default();

            // The first document defines `who`, so `{who}` resolves for it.
            let doc1 = parser.parse(":who: world\n\nHello {who}.\n");
            assert_eq!(rendered_paragraphs(&doc1), vec!["Hello world."]);

            // The second document does not define `who`; without the baseline
            // restore, `{who}` would still resolve to "world". Instead it stays
            // an unresolved literal reference.
            let doc2 = parser.parse("Hello {who}.\n");
            assert_eq!(rendered_paragraphs(&doc2), vec!["Hello {who}."]);
        }
    }

    mod leading_byte_order_mark {
        use crate::tests::prelude::*;

        #[test]
        fn bom_before_header_yields_title() {
            // A UTF-8 BOM precedes the document header. It must be stripped so
            // the `= ` title line is recognized rather than misparsed as a
            // paragraph.
            let doc = Parser::default().parse("\u{feff}= My Title\n\nbody");

            assert_eq!(doc.header().title(), Some("My Title"));
            assert_eq!(rendered_paragraphs(&doc), vec!["body"]);
        }

        #[test]
        fn bom_before_paragraph_is_stripped() {
            // With no header, the BOM must still be removed so it does not
            // become the first character of the paragraph's content.
            let doc = Parser::default().parse("\u{feff}Hello.\n");

            assert_eq!(rendered_paragraphs(&doc), vec!["Hello."]);
        }

        #[test]
        fn only_a_single_leading_bom_is_stripped() {
            // Only one leading BOM is stripped; a second U+FEFF is ordinary
            // content and survives into the paragraph text (matching
            // Asciidoctor).
            let doc = Parser::default().parse("\u{feff}\u{feff}Hello.\n");

            assert_eq!(rendered_paragraphs(&doc), vec!["\u{feff}Hello."]);
        }

        #[test]
        fn bom_precedes_front_matter_handling() {
            // The BOM is stripped before front-matter detection, so a `---`
            // fence that immediately follows the mark still opens front matter
            // when `skip-front-matter` is set.
            let doc = Parser::default()
                .with_intrinsic_attribute_bool(
                    "skip-front-matter",
                    true,
                    ModificationContext::ApiOnly,
                )
                .parse("\u{feff}---\ntitle: Doc\n---\n\n= My Title\n\nbody");

            assert_eq!(
                doc.attribute_value("front-matter"),
                InterpretedValue::Value("title: Doc")
            );
            assert_eq!(doc.header().title(), Some("My Title"));
        }
    }

    mod remap_attr_name {
        use super::super::remap_attr_name;

        #[test]
        fn strips_non_word_and_lower_cases_ascii() {
            assert_eq!(remap_attr_name("Foo Bar"), "foobar");
            assert_eq!(remap_attr_name("Foo 3^ # - Bar["), "foo3-bar");
            assert_eq!(remap_attr_name("My frog"), "myfrog");
        }

        #[test]
        fn remaps_legacy_aliases() {
            // `hardbreaks` and `numbered` are legacy aliases remapped to their
            // primary names, matching Asciidoctor's `Parser.store_attribute`.
            assert_eq!(remap_attr_name("hardbreaks"), "hardbreaks-option");
            assert_eq!(remap_attr_name("Hardbreaks"), "hardbreaks-option");
            assert_eq!(remap_attr_name("numbered"), "sectnums");
        }

        #[test]
        fn preserves_unicode_word_characters() {
            // Unicode letters and digits are word characters, so they survive
            // sanitization; the `{café}` / `{سمن}` references then resolve.
            assert_eq!(remap_attr_name("café"), "café");
            assert_eq!(remap_attr_name("سمن"), "سمن");
        }

        #[test]
        fn preserves_marks_and_join_controls() {
            // `\p{Word}` includes combining marks and join controls, so a
            // decomposed name and a name embedding a ZWNJ are not mangled.
            let decomposed = "cafe\u{301}";
            assert_eq!(remap_attr_name(decomposed), decomposed);

            let with_zwnj = "\u{645}\u{200c}\u{646}";
            assert_eq!(remap_attr_name(with_zwnj), with_zwnj);
        }

        #[test]
        fn folds_case_with_full_unicode() {
            // The name is folded with the full Unicode `to_lowercase()`, so a
            // reference lookup is case-insensitive. A fold that expands a
            // character (`İ` -> `i` + U+0307 combining dot above) is harmless:
            // an attribute reference is folded through the same function, so
            // definition and reference still land on the identical key.
            assert_eq!(remap_attr_name("He-Man"), "he-man");
            assert_eq!(remap_attr_name("İstanbul"), "i\u{307}stanbul");
            assert_eq!(remap_attr_name("İstanbul"), "İstanbul".to_lowercase());
        }
    }

    #[test]
    fn attribute_reference_resolves_case_insensitively() {
        // A reference is folded with the same Unicode `to_lowercase()` used to
        // store the name, so any casing of the reference resolves the entry.
        let doc = Parser::default().parse(":He-Man: the foe\n\n{he-man} / {HE-MAN} / {He-Man}");
        assert_eq!(
            rendered_paragraphs(&doc),
            vec!["the foe / the foe / the foe"]
        );
    }

    #[test]
    fn attribute_reference_case_fold_round_trips_when_it_expands() {
        // `İ` folds to `i` + U+0307 under `to_lowercase()`. Because both the
        // definition and the reference fold through that same function, the
        // entry stays reachable by its own spelling despite the expansion.
        let doc = Parser::default().parse(":İ: dotted\n\n{İ}");
        assert_eq!(rendered_paragraphs(&doc), vec!["dotted"]);
    }

    #[test]
    fn unicode_attribute_reference_resolves_in_preprocessor() {
        // The preprocessor (conditional directives, include targets) resolves
        // `{name}` references with the same Unicode word-character class as the
        // main substitution pass, so a Unicode-named attribute drives an
        // `ifeval` condition. See #726.
        let doc = Parser::default()
            .parse(":café: yes\n\nifeval::[\"{café}\" == \"yes\"]\nShown.\nendif::[]");
        assert_eq!(rendered_paragraphs(&doc), vec!["Shown."]);
    }

    #[test]
    fn case_insensitive_attribute_reference_resolves_in_preprocessor() {
        // The preprocessor folds a `{name}` reference the same way the main
        // substitution pass does, so a mismatched-case reference still drives
        // an `ifeval` condition.
        let doc = Parser::default()
            .parse(":Answer: yes\n\nifeval::[\"{answer}\" == \"yes\"]\nShown.\nendif::[]");
        assert_eq!(rendered_paragraphs(&doc), vec!["Shown."]);
    }

    #[test]
    fn owned_cell_warning_is_recorded_only_inside_an_owned_cell_source() {
        use std::sync::Arc;

        use crate::{
            parser::{SourceLine, SourceMap},
            warnings::WarningKind,
        };

        let mut p = Parser::default();

        // Outside an owned cell source there is no map to resolve against, so a
        // recorded warning has no origin and is dropped rather than queued.
        assert!(!p.is_in_owned_cell_source());
        p.record_owned_cell_warning(
            1,
            WarningKind::IncludeFileNotFound {
                target: "x.adoc".to_owned(),
            },
            None,
        );
        assert!(p.take_owned_cell_warnings().is_empty());

        // An explicit origin override is queued even without a cell source map.
        p.record_owned_cell_warning(
            1,
            WarningKind::UnterminatedConditionalDirective {
                directive: "ifdef::foo[]".to_owned(),
            },
            Some(SourceLine::new_included(Some("inc.adoc".to_owned()), 3)),
        );
        let overridden = p.take_owned_cell_warnings();
        let [overridden] = overridden.as_slice() else {
            panic!("expected exactly one recorded warning, got {overridden:?}");
        };
        assert_eq!(
            overridden.origin,
            SourceLine::new_included(Some("inc.adoc".to_owned()), 3)
        );

        // Publish a cell source map (output line 1 came from `cell.adoc` line
        // 2, the way the preprocessor would record an include-expanded
        // cell).
        let mut sm = SourceMap::default();
        sm.append(
            1,
            Some("cell.adoc"),
            true,
            2,
            crate::parser::Fidelity::Verbatim,
        );
        p.push_owned_cell_source_map(Arc::new(sm));
        assert!(p.is_in_owned_cell_source());

        // Now the same call resolves the line to its origin and queues the
        // warning with that pre-resolved (file, line).
        p.record_owned_cell_warning(
            1,
            WarningKind::IncludeFileNotFound {
                target: "y.adoc".to_owned(),
            },
            None,
        );
        let recorded = p.take_owned_cell_warnings();
        let [recorded] = recorded.as_slice() else {
            panic!("expected exactly one recorded warning, got {recorded:?}");
        };
        assert_eq!(
            recorded.origin,
            SourceLine::new_included(Some("cell.adoc".to_owned()), 2)
        );
        assert_eq!(
            recorded.warning,
            WarningKind::IncludeFileNotFound {
                target: "y.adoc".to_owned()
            }
        );

        // Taking drains the buffer, and popping restores the not-in-owned-cell
        // state.
        assert!(p.take_owned_cell_warnings().is_empty());
        p.pop_owned_cell_source_map();
        assert!(!p.is_in_owned_cell_source());
    }

    #[test]
    fn creates_catalog_if_needed() {
        let mut p = Parser::default();
        let doc = p.parse("= Hello, World!\n\n== First Section Title");
        let cat = doc.catalog();
        assert!(cat.refs.contains_key("_first_section_title"));

        let doc = p.parse("= Hello, World!\n\n== Second Section Title");
        let cat = doc.catalog();
        assert!(!cat.refs.contains_key("_first_section_title"));
        assert!(cat.refs.contains_key("_second_section_title"));
    }

    #[test]
    fn with_intrinsic_attribute() {
        let p =
            Parser::default().with_intrinsic_attribute("foo", "bar", ModificationContext::Anywhere);

        assert_eq!(p.attribute_value("foo"), InterpretedValue::Value("bar"));
        assert_eq!(p.attribute_value("foo2"), InterpretedValue::Unset);

        assert!(p.is_attribute_set("foo"));
        assert!(!p.is_attribute_set("foo2"));
        assert!(!p.is_attribute_set("xyz"));
    }

    #[test]
    fn with_intrinsic_attribute_strips_soft_set_modifier() {
        // A single trailing `@` on an API value is AsciiDoc's soft-set
        // modifier: it is stripped from the stored value.
        let mut p = Parser::default().with_intrinsic_attribute(
            "myattr",
            "hello@",
            ModificationContext::ApiOnly,
        );

        assert_eq!(
            p.attribute_value("myattr"),
            InterpretedValue::Value("hello")
        );

        // The stored value flows through to an attribute reference: `{myattr}`
        // resolves to `hello`, not `hello@`.
        let doc = p.parse("{myattr}");
        assert_eq!(rendered_paragraphs(&doc), vec!["hello"]);
    }

    #[test]
    fn soft_set_modifier_makes_value_overridable_by_document() {
        // The soft-set `@` also relaxes the modification context to `Anywhere`,
        // so a document `:name:` entry overrides the API value even though the
        // caller passed the locked `ApiOnly` context.
        let doc = Parser::default()
            .with_intrinsic_attribute("cash", "heroes@", ModificationContext::ApiOnly)
            .parse(":cash: money");

        assert_eq!(
            doc.attribute_value("cash"),
            InterpretedValue::Value("money")
        );
    }

    #[test]
    fn without_soft_set_modifier_api_value_is_locked() {
        // The same value *without* the `@` keeps the caller's `ApiOnly`
        // context, so the document assignment is rejected and the API
        // value stands.
        let doc = Parser::default()
            .with_intrinsic_attribute("cash", "heroes", ModificationContext::ApiOnly)
            .parse(":cash: money");

        assert_eq!(
            doc.attribute_value("cash"),
            InterpretedValue::Value("heroes")
        );
    }

    #[test]
    fn soft_set_modifier_strips_only_one_trailing_at() {
        // Only the final `@` is the modifier, mirroring Ruby's `String#chop`; a
        // preceding `@` is retained as part of the value.
        let p = Parser::default().with_intrinsic_attribute(
            "myattr",
            "hello@@",
            ModificationContext::ApiOnly,
        );

        assert_eq!(
            p.attribute_value("myattr"),
            InterpretedValue::Value("hello@")
        );
    }

    #[test]
    fn non_trailing_at_is_not_a_soft_set_modifier() {
        // A `@` that is not the final character is an ordinary value character.
        let p = Parser::default().with_intrinsic_attribute(
            "myattr",
            "foo@bar",
            ModificationContext::ApiOnly,
        );

        assert_eq!(
            p.attribute_value("myattr"),
            InterpretedValue::Value("foo@bar")
        );
    }

    #[test]
    fn with_intrinsic_attribute_remaps_legacy_aliases() {
        // An API-supplied `hardbreaks` (Asciidoctor's `-a hardbreaks`) is a
        // legacy alias remapped to `hardbreaks-option`, exactly as the same
        // attribute written as a header entry (`:hardbreaks:`) is. Without the
        // remap the API form is stored verbatim as `hardbreaks` and the
        // paragraph's post-replacement check (which consults
        // `hardbreaks-option`) never sees it.
        let mut p = Parser::default().with_intrinsic_attribute(
            "hardbreaks",
            "",
            ModificationContext::Anywhere,
        );

        assert!(p.is_attribute_set("hardbreaks-option"));

        // The end-to-end effect: each unwrapped line gains a hard line break.
        let doc = p.parse("First line\nSecond line");
        assert_eq!(
            rendered_paragraphs(&doc),
            vec!["First line<br>\nSecond line"]
        );
    }

    #[test]
    fn api_set_flexible_attribute_is_unlocked_after_the_header() {
        // An API-*set* `sectnums` (here via the `numbered` alias) is a flexible
        // attribute: it seeds numbering on, but is unlocked once the header is
        // parsed so a body `:sectnums!:` still takes effect. Modeled as the
        // html5 converter applies it: an `ApiOnly` override on `numbered`.
        let mut p = Parser::default().with_intrinsic_attribute(
            "numbered",
            "",
            ModificationContext::ApiOnly,
        );

        // Before any parse the alias is stored, locked, under `sectnums`.
        assert!(p.is_attribute_set("sectnums"));

        // A body `:sectnums!:` turns numbering back off for the sections that
        // follow it: the unlock let the assignment through.
        let doc = p.parse("= Title\n\n== On\n\n:sectnums!:\n\n== Off");
        let nums: Vec<Option<String>> = crate::tests::prelude::all_sections(&doc)
            .iter()
            .map(|s| s.section_number().map(|n| n.to_string()))
            .collect();

        assert_eq!(nums, vec![Some("1".to_string()), None]);
    }

    #[test]
    fn api_unset_flexible_attribute_stays_locked() {
        // An API-*unset* `sectnums` (here via `numbered!`, i.e. the alias set
        // to `false`) stays locked: a body `:sectnums:` cannot
        // re-enable numbering.
        let mut p = Parser::default().with_intrinsic_attribute_bool(
            "numbered",
            false,
            ModificationContext::ApiOnly,
        );

        assert!(!p.is_attribute_set("sectnums"));

        let doc = p.parse("= Title\n\n:sectnums:\n\n== Still Off");
        let nums: Vec<Option<String>> = crate::tests::prelude::all_sections(&doc)
            .iter()
            .map(|s| s.section_number().map(|n| n.to_string()))
            .collect();

        assert_eq!(nums, vec![None]);
    }

    // Under `SafeMode::Server` or greater, `docdir` reads as empty and
    // `docfile` is relativized against `docdir`; see #735 and the ported
    // upstream tests in `tests/asciidoctor_rb/attributes_test.rs`. These cover
    // crate-specific edge cases not exercised by the single upstream test.
    #[test]
    fn masks_docdir_and_docfile_under_secure_mode() {
        // Secure (the default) is stricter than Server, so masking also
        // applies.
        let p = Parser::default()
            .with_intrinsic_attribute("docdir", "/some/dir", ModificationContext::ApiOnly)
            .with_intrinsic_attribute(
                "docfile",
                "/some/dir/sample.adoc",
                ModificationContext::ApiOnly,
            );
        assert_eq!(p.safe_mode(), SafeMode::Secure);
        assert_eq!(p.attribute_value("docdir"), InterpretedValue::Value(""));
        assert_eq!(
            p.attribute_value("docfile"),
            InterpretedValue::Value("sample.adoc")
        );

        // The masked `docdir` is still a *set* (present) attribute.
        assert!(p.is_attribute_set("docdir"));
        assert!(p.has_attribute("docfile"));
    }

    #[test]
    fn relativizes_docfile_in_a_subdirectory_of_docdir() {
        // A `docfile` nested below `docdir` keeps its sub-path relative to
        // `docdir` (not merely its base name), matching Asciidoctor's
        // `docfile[(docdir.length + 1)..-1]` slice.
        let p = Parser::default()
            .with_safe_mode(SafeMode::Server)
            .with_intrinsic_attribute("docdir", "/some/dir", ModificationContext::ApiOnly)
            .with_intrinsic_attribute(
                "docfile",
                "/some/dir/sub/sample.adoc",
                ModificationContext::ApiOnly,
            );
        assert_eq!(
            p.attribute_value("docfile"),
            InterpretedValue::Value("sub/sample.adoc")
        );
    }

    #[test]
    fn relativizes_docfile_not_under_docdir_to_its_basename() {
        // An inconsistent `docdir` / `docfile` pairing (docfile not under
        // docdir) must not be truncated at an unrelated byte offset; it
        // relativizes to the base name instead (see #735 review feedback).
        let p = Parser::default()
            .with_safe_mode(SafeMode::Server)
            .with_intrinsic_attribute("docdir", "/some/dir", ModificationContext::ApiOnly)
            .with_intrinsic_attribute(
                "docfile",
                "/some/different/file.adoc",
                ModificationContext::ApiOnly,
            );
        assert_eq!(
            p.attribute_value("docfile"),
            InterpretedValue::Value("file.adoc")
        );
    }

    #[test]
    fn docfile_without_docdir_falls_back_to_basename_under_server_mode() {
        let p = Parser::default()
            .with_safe_mode(SafeMode::Server)
            .with_intrinsic_attribute(
                "docfile",
                "/some/dir/sample.adoc",
                ModificationContext::ApiOnly,
            );
        assert_eq!(
            p.attribute_value("docfile"),
            InterpretedValue::Value("sample.adoc")
        );
    }

    #[test]
    fn does_not_mask_docdir_and_docfile_below_server_mode() {
        // Below Server, the API-provided values pass through verbatim.
        let p = Parser::default()
            .with_safe_mode(SafeMode::Safe)
            .with_intrinsic_attribute("docdir", "/some/dir", ModificationContext::ApiOnly)
            .with_intrinsic_attribute(
                "docfile",
                "/some/dir/sample.adoc",
                ModificationContext::ApiOnly,
            );
        assert_eq!(
            p.attribute_value("docdir"),
            InterpretedValue::Value("/some/dir")
        );
        assert_eq!(
            p.attribute_value("docfile"),
            InterpretedValue::Value("/some/dir/sample.adoc")
        );
    }

    #[test]
    fn unset_docdir_and_docfile_stay_missing_under_server_mode() {
        // Masking never conjures a value for an attribute that was never set,
        // so a reference to an unset `docdir` / `docfile` still
        // resolves as missing.
        let p = Parser::default().with_safe_mode(SafeMode::Server);
        assert_eq!(p.attribute_value("docdir"), InterpretedValue::Unset);
        assert_eq!(p.attribute_value("docfile"), InterpretedValue::Unset);
        assert!(!p.has_attribute("docdir"));
        assert!(!p.has_attribute("docfile"));
    }

    #[test]
    fn leaves_non_string_docdir_and_docfile_untouched_under_server_mode() {
        // A `docdir` / `docfile` present as a boolean flag (not a path string)
        // carries no host path to leak, so the masking has nothing to blank or
        // relativize and leaves the (empty) `Set` value as-is.
        let p = Parser::default()
            .with_safe_mode(SafeMode::Server)
            .with_intrinsic_attribute_bool("docdir", true, ModificationContext::ApiOnly)
            .with_intrinsic_attribute_bool("docfile", true, ModificationContext::ApiOnly);
        assert_eq!(p.attribute_value("docdir"), InterpretedValue::Set);
        assert_eq!(p.attribute_value("docfile"), InterpretedValue::Set);
    }

    #[test]
    fn with_intrinsic_attribute_set() {
        let p = Parser::default().with_intrinsic_attribute_bool(
            "foo",
            true,
            ModificationContext::Anywhere,
        );

        assert_eq!(p.attribute_value("foo"), InterpretedValue::Set);
        assert_eq!(p.attribute_value("foo2"), InterpretedValue::Unset);

        assert!(p.is_attribute_set("foo"));
        assert!(!p.is_attribute_set("foo2"));
        assert!(!p.is_attribute_set("xyz"));
    }

    #[test]
    fn with_intrinsic_attribute_unset() {
        let p = Parser::default().with_intrinsic_attribute_bool(
            "foo",
            false,
            ModificationContext::Anywhere,
        );

        assert_eq!(p.attribute_value("foo"), InterpretedValue::Unset);
        assert_eq!(p.attribute_value("foo2"), InterpretedValue::Unset);

        assert!(!p.is_attribute_set("foo"));
        assert!(!p.is_attribute_set("foo2"));
        assert!(!p.is_attribute_set("xyz"));
    }

    #[test]
    fn can_not_override_locked_default_value() {
        let mut parser = Parser::default();

        let doc = parser.parse(":max-include-depth: 3");

        assert_eq!(
            doc.warnings().next().unwrap().kind,
            WarningKind::AttributeValueIsLocked {
                name: "max-include-depth".to_owned()
            }
        );

        assert_eq!(
            parser.attribute_value("max-include-depth"),
            InterpretedValue::Value("64")
        );
    }

    #[test]
    fn document_can_redefine_a_character_replacement_attribute() {
        // As in Asciidoctor, `sp`, `empty`, `gt` and the like are ordinary
        // attributes that a document may redefine, in the header or the body.
        let mut parser = Parser::default();

        let doc = parser.parse(":sp: X\n:gt: G\n\na{sp}b{gt}\n\n:empty: E\n\n{empty}");

        assert!(doc.warnings().next().is_none());
        assert_eq!(rendered_paragraphs(&doc), ["aXbG", "E"]);
    }

    #[test]
    fn unset_character_replacement_attribute_keeps_its_value() {
        // Asciidoctor falls back to its intrinsic table for a reference to an
        // attribute the document does not define, so an unset `sp` still
        // reads as a space.
        let mut parser = Parser::default();

        let doc = parser.parse(":!sp:\n\na{sp}b\n\n:sp: X\n:sp!:\n\nc{sp}d");

        assert_eq!(rendered_paragraphs(&doc), ["a b", "c d"]);

        let mut parser = Parser::default().with_intrinsic_attribute_bool(
            "nbsp",
            false,
            ModificationContext::ApiOnly,
        );
        assert_eq!(
            parser.attribute_value("nbsp"),
            InterpretedValue::Value("&#160;")
        );

        // An unset through the API locks the attribute as any other does.
        let doc = parser.parse(":nbsp: N\n\na{nbsp}b");
        assert_eq!(rendered_paragraphs(&doc), ["a&#160;b"]);
        assert_eq!(
            doc.warnings().next().unwrap().kind,
            WarningKind::AttributeValueIsLocked {
                name: "nbsp".to_owned()
            }
        );
    }

    #[test]
    fn character_replacement_attribute_is_not_defined_in_a_conditional() {
        // Asciidoctor keeps these apart from the document's attributes, so a
        // conditional finds one only where something set it (issue #1774, item
        // 8). Expected values are Asciidoctor 2.0.26's.
        for (above, name, defined) in [
            ("", "sp", false),
            ("", "nbsp", false),
            ("", "AMP", false),
            (":!sp:", "sp", false),
            (":sp: X\n:sp!:", "sp", false),
            (":sp: X", "sp", true),
            (":sp:", "sp", true),
            // Even where the value is the one it has anyway.
            (":blank: {empty}", "blank", true),
            (":x: {counter:sp}", "sp", true),
            (":x: 1", "sp,x", true),
            (":x: 1", "sp+x", false),
        ] {
            let source = format!("{above}\n\nifdef::{name}[]\nyes\nendif::[]\nifndef::{name}[no]");
            let doc = Parser::default().parse(&source);

            assert_eq!(
                rendered_paragraphs(&doc).last().map(String::as_str),
                Some(if defined { "yes" } else { "no" }),
                "{source}"
            );
        }

        // So an AsciiDoc table cell does not inherit one, and may define its
        // own unless the document around it did.
        for (above, expected) in [("", "aXb"), (":sp: Y", "aYb"), (":sp!:", "aXb")] {
            let source = format!("{above}\n\n[cols=1a]\n|===\n|:sp: X\n\na{{sp}}b\n|===");
            let doc = Parser::default().parse(&source);
            assert!(format!("{doc:?}").contains(expected), "{source}");
        }

        // Nor is there a value for a counter of that name to go on from.
        let doc = Parser::default().parse("{counter:sp} {counter:sp}\n\n:gt: 4\n\n{counter:gt}");
        assert_eq!(rendered_paragraphs(&doc), ["1 2", "5"]);

        // One set through the API is defined; one unset through it is not.
        for (value, expected) in [(Some("&#160;"), "yes"), (None, "no")] {
            let parser = Parser::default();
            let mut parser = match value {
                Some(value) => {
                    parser.with_intrinsic_attribute("nbsp", value, ModificationContext::Anywhere)
                }
                None => parser.with_intrinsic_attribute_bool(
                    "nbsp",
                    false,
                    ModificationContext::Anywhere,
                ),
            };

            let doc = parser.parse("ifdef::nbsp[yes]\nifndef::nbsp[no]");
            assert_eq!(rendered_paragraphs(&doc), [expected]);
        }

        // API callers read them as before.
        let mut parser = Parser::default();
        assert!(parser.is_attribute_set("sp"));
        assert!(parser.has_attribute("sp"));

        let doc = parser.parse(":sp: X\n:sp!:\n\nx");
        assert!(doc.is_attribute_set("sp"));
        assert!(doc.has_attribute("sp"));
        assert_eq!(doc.attribute_value("sp"), InterpretedValue::Value(" "));
    }

    #[test]
    fn asciidoc_parser_version_is_predefined() {
        // The crate predefines `asciidoc-parser-version` with its own version
        // (the parser-specific counterpart of Ruby Asciidoctor's
        // `asciidoctor-version` intrinsic).
        let mut parser = Parser::default();

        assert_eq!(
            parser.attribute_value("asciidoc-parser-version"),
            InterpretedValue::Value(env!("CARGO_PKG_VERSION"))
        );

        // The value is available to attribute references and `ifeval`
        // expressions in document content.
        let doc = parser.parse(concat!(
            "= Title\n",
            "\n",
            "ifeval::['{asciidoc-parser-version}' >= '0.1.0']\n",
            "v{asciidoc-parser-version}\n",
            "endif::[]\n",
        ));

        assert_eq!(
            rendered_paragraphs(&doc),
            vec![format!("v{}", env!("CARGO_PKG_VERSION"))]
        );
    }

    #[test]
    fn asciidoc_parser_version_is_locked() {
        // The parser version describes the processor itself, so a document
        // assignment is rejected with a warning and the built-in value stays
        // in place.
        let mut parser = Parser::default();

        let doc = parser.parse(":asciidoc-parser-version: 99.99.99");

        assert_eq!(
            doc.warnings().next().unwrap().kind,
            WarningKind::AttributeValueIsLocked {
                name: "asciidoc-parser-version".to_owned()
            }
        );

        assert_eq!(
            parser.attribute_value("asciidoc-parser-version"),
            InterpretedValue::Value(env!("CARGO_PKG_VERSION"))
        );
    }

    #[test]
    fn asciidoctor_version_is_predefined() {
        // The crate predefines `asciidoctor-version` with the Asciidoctor
        // release whose behavior it implements, so documents written against
        // Asciidoctor's own intrinsic behave the same here.
        let mut parser = Parser::default();

        assert_eq!(
            parser.attribute_value("asciidoctor-version"),
            InterpretedValue::Value(crate::ASCIIDOCTOR_VERSION)
        );

        // The value is available to `ifdef` gating and to attribute references
        // and `ifeval` expressions in document content.
        let doc = parser.parse(concat!(
            "= Title\n",
            "\n",
            "ifdef::asciidoctor-version[]\n",
            "ifeval::['{asciidoctor-version}' >= '0.1.0']\n",
            "v{asciidoctor-version}\n",
            "endif::[]\n",
            "endif::[]\n",
        ));

        assert_eq!(
            rendered_paragraphs(&doc),
            vec![format!("v{}", crate::ASCIIDOCTOR_VERSION)]
        );
    }

    #[test]
    fn asciidoctor_version_is_locked() {
        // Like its `asciidoc-parser-version` companion, this describes the
        // processor itself, so a document assignment is rejected with a warning
        // and the built-in value stays in place.
        let mut parser = Parser::default();

        let doc = parser.parse(":asciidoctor-version: 99.99.99");

        assert_eq!(
            doc.warnings().next().unwrap().kind,
            WarningKind::AttributeValueIsLocked {
                name: "asciidoctor-version".to_owned()
            }
        );

        assert_eq!(
            parser.attribute_value("asciidoctor-version"),
            InterpretedValue::Value(crate::ASCIIDOCTOR_VERSION)
        );
    }

    #[test]
    fn asciidoctor_flag_is_predefined() {
        // The crate predefines the always-set `asciidoctor` boolean flag, so a
        // document guarding Asciidoctor-only content with
        // `ifdef::asciidoctor[]` behaves the same here. A `////`
        // comment block containing a directive that would corrupt it
        // once the flag is defined must stay untouched (see issue
        // #810).
        let mut parser = Parser::default();

        assert_eq!(parser.attribute_value("asciidoctor"), InterpretedValue::Set);

        let doc = parser.parse(concat!(
            "= Title\n",
            "\n",
            "ifdef::asciidoctor[]\n",
            "shown when asciidoctor is set\n",
            "endif::[]\n",
            "\n",
            "////\n",
            "ifdef::asciidoctor[////]\n",
            "////\n",
            "\n",
            "line after comment block\n",
        ));

        assert_eq!(
            rendered_paragraphs(&doc),
            vec![
                "shown when asciidoctor is set".to_owned(),
                "line after comment block".to_owned(),
            ]
        );
    }

    #[test]
    fn asciidoctor_flag_is_locked() {
        // Like the version intrinsics, the flag describes the processor itself,
        // so a document assignment is rejected with a warning and the built-in
        // value stays in place.
        let mut parser = Parser::default();

        let doc = parser.parse(":asciidoctor: 99.99.99");

        assert_eq!(
            doc.warnings().next().unwrap().kind,
            WarningKind::AttributeValueIsLocked {
                name: "asciidoctor".to_owned()
            }
        );

        assert_eq!(parser.attribute_value("asciidoctor"), InterpretedValue::Set);
    }

    #[test]
    fn asciidoc_parser_version_distinguishes_the_two_processors() {
        // Both version intrinsics are defined, so a document tells the
        // processors apart via `asciidoc-parser-version`, which Ruby
        // Asciidoctor does not define.
        let mut parser = Parser::default();

        let doc = parser.parse(concat!(
            "= Title\n",
            "\n",
            "ifdef::asciidoc-parser-version[]\n",
            "This is asciidoc-parser.\n",
            "endif::[]\n",
        ));

        assert_eq!(rendered_paragraphs(&doc), vec!["This is asciidoc-parser."]);
    }

    #[test]
    fn silently_locked_intrinsic_rejects_header_and_body_without_warning() {
        // A silently-locked `ApiOnly` intrinsic (as a converter would seed a
        // safe-mode-restricted attribute) rejects both a header assignment and
        // a body assignment of the same name, leaving the value
        // unchanged and recording no warning.
        let mut parser = Parser::default().with_intrinsic_attribute(
            "backend",
            "html5",
            IntrinsicAttributeOptions::new(ModificationContext::ApiOnly).silent_when_locked(true),
        );

        let doc = parser.parse(concat!(
            "= Title\n",
            ":backend: docbook5\n",
            "\n",
            "Body paragraph.\n",
            "\n",
            ":backend: manpage\n",
        ));

        assert_eq!(doc.warnings().count(), 0);
        assert_eq!(
            parser.attribute_value("backend"),
            InterpretedValue::Value("html5")
        );
    }

    #[test]
    fn silently_locked_bool_intrinsic_rejects_without_warning() {
        let mut parser = Parser::default().with_intrinsic_attribute_bool(
            "sectids",
            true,
            IntrinsicAttributeOptions::new(ModificationContext::ApiOnly).silent_when_locked(true),
        );

        let doc = parser.parse(concat!("= Title\n", ":!sectids:\n"));

        assert_eq!(doc.warnings().count(), 0);
        assert_eq!(parser.attribute_value("sectids"), InterpretedValue::Set);
    }

    #[test]
    fn silently_locked_bool_intrinsic_false_is_unset() {
        // A `false` flag records an `Unset` tombstone, and a locked (`ApiOnly`)
        // attribute rejects a document body reassignment without warning.
        let mut parser = Parser::default().with_intrinsic_attribute_bool(
            "sectids",
            false,
            IntrinsicAttributeOptions::new(ModificationContext::ApiOnly).silent_when_locked(true),
        );

        let doc = parser.parse(concat!("= Title\n", ":sectids:\n"));

        assert_eq!(doc.warnings().count(), 0);
        assert_eq!(parser.attribute_value("sectids"), InterpretedValue::Unset);
    }

    #[test]
    fn normally_locked_intrinsic_still_warns() {
        // Regression: a non-silent `ApiOnly` intrinsic still records
        // `AttributeValueIsLocked` when the document tries to reassign it.
        let mut parser = Parser::default().with_intrinsic_attribute(
            "backend",
            "html5",
            ModificationContext::ApiOnly,
        );

        let doc = parser.parse(concat!("= Title\n", ":backend: docbook5\n"));

        assert_eq!(
            doc.warnings().next().unwrap().kind,
            WarningKind::AttributeValueIsLocked {
                name: "backend".to_owned()
            }
        );
        assert_eq!(
            parser.attribute_value("backend"),
            InterpretedValue::Value("html5")
        );
    }

    #[test]
    fn catalog_transferred_to_document() {
        let mut parser = Parser::default();
        let doc = parser.parse("= Test Document\n\nSome content");

        let catalog = doc.catalog();
        assert!(catalog.is_empty());

        // The catalog was transferred to the document, leaving the parser with
        // an empty catalog.
        assert!(parser.catalog.borrow().is_empty());
    }

    #[test]
    fn block_ids_registered_in_catalog() {
        let mut parser = Parser::default();
        let doc = parser.parse("= Test Document\n\n[#my-block]\nSome content with an ID");

        let catalog = doc.catalog();
        assert!(!catalog.is_empty());
        assert!(catalog.contains_id("my-block"));

        let entry = catalog.entry("my-block").unwrap();
        assert_eq!(entry.id, "my-block");
        assert_eq!(entry.ref_type, crate::document::RefType::Anchor);
    }

    /// A simple test renderer that modifies special characters differently
    /// from the default HTML renderer.
    #[derive(Debug)]
    struct TestRenderer;

    impl InlineRenderer for TestRenderer {
        fn render_special_character(
            &self,
            type_: SpecialCharacter,
            _context: &RenderContext,
            dest: &mut String,
        ) {
            // Custom rendering: wrap special characters in brackets.
            match type_ {
                SpecialCharacter::Lt => dest.push_str("[LT]"),
                SpecialCharacter::Gt => dest.push_str("[GT]"),
                SpecialCharacter::Ampersand => dest.push_str("[AMP]"),
            }
        }

        fn render_styled(
            &self,
            _styled: &Styled<'_>,
            body: &str,
            _context: &RenderContext,
            dest: &mut String,
        ) {
            dest.push_str(body);
        }

        fn render_stem(&self, stem: &Stem<'_>, _context: &RenderContext, dest: &mut String) {
            dest.push_str(&stem.value);
        }

        fn render_character_replacement(
            &self,
            _type_: CharacterReplacementType,
            _context: &RenderContext,
            dest: &mut String,
        ) {
            dest.push_str("[CHAR]");
        }

        fn render_line_break(&self, _context: &RenderContext, dest: &mut String) {
            dest.push_str("[BR]");
        }

        fn render_image(&self, _image: &Image<'_>, _context: &RenderContext, dest: &mut String) {
            dest.push_str("[IMAGE]");
        }

        fn image_uri(
            &self,
            target_image_path: &str,
            _asset_dir_key: Option<&str>,
            _context: &RenderContext,
        ) -> String {
            target_image_path.to_string()
        }

        fn render_icon(&self, _icon: &Image<'_>, _context: &RenderContext, dest: &mut String) {
            dest.push_str("[ICON]");
        }

        fn render_link(
            &self,
            _link: &Ref<'_>,
            _text: &str,
            _context: &RenderContext,
            dest: &mut String,
        ) {
            dest.push_str("[LINK]");
        }

        fn render_anchor(
            &self,
            anchor: &Anchor<'_>,
            _reftext: Option<&str>,
            _context: &RenderContext,
            dest: &mut String,
        ) {
            dest.push_str(&format!("[ANCHOR:{}]", anchor.id));
        }

        fn render_xref(
            &self,
            params: &XrefRenderParams,
            _context: &RenderContext,
            dest: &mut String,
        ) {
            dest.push_str(&format!("[XREF:{}]", params.target));
        }

        fn render_callout(
            &self,
            callout: &Callout<'_>,
            _context: &RenderContext,
            dest: &mut String,
        ) {
            dest.push_str(&format!("[CALLOUT:{}]", callout.number));
        }

        fn render_index_term(
            &self,
            _index_term: &IndexTerm<'_>,
            visible_term: Option<&str>,
            _context: &RenderContext,
            dest: &mut String,
        ) {
            match visible_term {
                Some(term) => dest.push_str(&format!("[INDEXTERM:{term}]")),
                None => dest.push_str("[INDEXTERM]"),
            }
        }

        fn render_ui(&self, ui: &Ui<'_>, _context: &RenderContext, dest: &mut String) {
            match &ui.kind {
                UiKind::Button(text) => dest.push_str(&format!("[BUTTON:{text}]")),

                UiKind::Keyboard(keys) => {
                    let keys: Vec<&str> = keys.iter().map(|k| k.as_ref()).collect();
                    dest.push_str(&format!("[KBD:{}]", keys.join("+")));
                }

                UiKind::Menu { menu, .. } => dest.push_str(&format!("[MENU:{menu}]")),
            }
        }

        fn render_footnote(
            &self,
            footnote: &Footnote<'_>,
            _context: &RenderContext,
            dest: &mut String,
        ) {
            match footnote.number.as_deref() {
                Some(index) => dest.push_str(&format!("[FOOTNOTE:{index}]")),
                None => dest.push_str(&format!(
                    "[FOOTNOTE:{}]",
                    footnote.id.as_deref().unwrap_or("")
                )),
            }
        }
    }

    #[test]
    fn with_inline_renderer() {
        let mut parser = Parser::default().with_inline_renderer(TestRenderer);

        // Parse a simple document with special characters and a footnote.
        let doc = parser.parse("Hello & goodbye < world > test footnote:[a note]");

        // The document should parse successfully.
        assert_eq!(doc.warnings().count(), 0);

        // Get the first block from the document.
        let block = doc.child_blocks().next().unwrap();

        let Block::Simple(simple_block) = block else {
            panic!("Expected simple block, got: {block:?}");
        };

        // Our custom renderer should show [AMP], [LT], and [GT] instead of HTML
        // entities, and a resolved footnote as [FOOTNOTE:<index>].
        assert_eq!(
            simple_block.content().rendered(),
            "Hello [AMP] goodbye [LT] world [GT] test [FOOTNOTE:1]"
        );
    }

    #[test]
    fn custom_renderer_renders_unresolved_footnote() {
        let mut parser = Parser::default().with_inline_renderer(TestRenderer);

        // An unresolved footnote reference exercises the renderer's `None`
        // (no index) branch, which our custom renderer shows as
        // [FOOTNOTE:<text>].
        let doc = parser.parse("test.footnote:missing[]");

        let block = doc.child_blocks().next().unwrap();
        let Block::Simple(simple_block) = block else {
            panic!("Expected simple block, got: {block:?}");
        };

        assert_eq!(simple_block.content().rendered(), "test.[FOOTNOTE:missing]");
    }

    #[test]
    fn custom_renderer_renders_links_and_index_terms() {
        // `render_link` takes the node plus its folded display text, and
        // `render_index_term` the node plus its folded visible term, so this
        // pins that both overrides are reached and that a concealed term
        // (no visible text) is distinguishable from a flow one.
        let mut parser = Parser::default().with_inline_renderer(TestRenderer);

        let doc =
            parser.parse("See https://example.org[Docs] for ((tigers)) and indexterm:[bears].");

        let block = doc.child_blocks().next().unwrap();
        let Block::Simple(simple_block) = block else {
            panic!("Expected simple block, got: {block:?}");
        };

        assert_eq!(
            simple_block.content().rendered(),
            "See [LINK] for [INDEXTERM:tigers] and [INDEXTERM]."
        );
    }

    #[test]
    fn custom_renderer_renders_ui_macros_and_callouts() {
        // The UI-macro and callout overrides take the node (or its fields)
        // rather than a `*RenderParams` struct, so this pins that they are
        // reached and read the values the node carries.
        let mut parser = Parser::default().with_inline_renderer(TestRenderer);

        let doc = parser.parse(
            ":experimental:\n\nPress kbd:[Ctrl,T] then btn:[OK] from menu:File[Save As].\n\n\
             [source]\n----\nlet x = 1; # <1>\n----",
        );

        let rendered: Vec<String> = doc
            .child_blocks()
            .filter_map(|b| match b {
                Block::Simple(s) => Some(s.content().rendered().to_string()),
                Block::RawDelimited(r) => Some(r.content().rendered().to_string()),
                _ => None,
            })
            .collect();

        assert_eq!(
            rendered,
            vec![
                "Press [KBD:Ctrl+T] then [BUTTON:OK] from [MENU:File].".to_string(),
                "let x = 1; [CALLOUT:1]".to_string(),
            ]
        );
    }

    /// A custom [`PathResolver`](crate::parser::PathResolver) that rewrites
    /// every asset target under a fixed content root, ignoring the start path.
    /// Stands in for a host (Antora/Zola-style) that maps targets through a
    /// virtual filesystem or URL scheme.
    #[derive(Debug)]
    struct CdnPathResolver;

    impl crate::parser::PathResolver for CdnPathResolver {
        fn web_path(&self, target: &str, _start: Option<&str>) -> String {
            format!("https://cdn.example.com/{target}")
        }
    }

    #[test]
    fn with_path_resolver() {
        let mut parser = Parser::default().with_path_resolver(CdnPathResolver);

        // An inline image's `src` is resolved through the path resolver, so the
        // custom resolver should rewrite it under the content root.
        let doc = parser.parse("image:tiger.png[tiger]");

        let block = doc.child_blocks().next().unwrap();
        let Block::Simple(simple_block) = block else {
            panic!("Expected simple block, got: {block:?}");
        };

        assert_eq!(
            simple_block.content().rendered(),
            r#"<span class="image"><img src="https://cdn.example.com/tiger.png" alt="tiger"></span>"#
        );
    }

    mod resolve_show_title {
        use crate::parser::{ModificationContext, Parser};

        fn with(name: &str, set: bool) -> Parser {
            Parser::default().with_intrinsic_attribute_bool(
                name,
                set,
                ModificationContext::Anywhere,
            )
        }

        #[test]
        fn neither_present_uses_default() {
            assert!(Parser::default().resolve_show_title(true));
            assert!(!Parser::default().resolve_show_title(false));
        }

        #[test]
        fn showtitle_takes_precedence_and_decides() {
            // Present and set -> shown; present and unset -> hidden, regardless
            // of the default.
            assert!(with("showtitle", true).resolve_show_title(false));
            assert!(!with("showtitle", false).resolve_show_title(true));
        }

        #[test]
        fn unset_showtitle_alone_still_hides_via_the_mirrored_notitle() {
            // A merely-present-but-unset `showtitle` decides the outcome
            // (hidden) even with no document entry for either spelling at
            // all. An `ApiOnly` hard unset mirrors an unlocked `notitle: Set`
            // as a side effect (issue #1148; see
            // `notitle_showtitle_linkage::api_hard_unset_of_showtitle_plants_
            // an_unlocked_notitle_mirror`), so this resolves via the
            // `notitle`-present branch rather than `showtitle`'s own
            // present-but-unset fallback -- either way, the resolved
            // visibility is the same.
            let parser = Parser::default().with_intrinsic_attribute_bool(
                "showtitle",
                false,
                ModificationContext::ApiOnly,
            );
            assert!(parser.has_attribute("notitle"));
            assert!(!parser.resolve_show_title(true));
        }

        #[test]
        fn notitle_is_the_complement_when_showtitle_absent() {
            // notitle set -> hidden; notitle unset -> shown.
            assert!(!with("notitle", true).resolve_show_title(true));
            assert!(with("notitle", false).resolve_show_title(false));
        }
    }

    mod notitle_showtitle_linkage {
        use crate::{
            blocks::{Block, FindBlocks},
            document::InterpretedValue,
            parser::{ModificationContext, Parser},
        };

        // Asciidoctor asciidoctor/asciidoctor#3804: `notitle` and `showtitle`
        // are two spellings of one title-visibility toggle, wired as inverses.
        // Assigning either updates the partner so the resolved document carries
        // one consistent signal — following Asciidoctor's hash semantics, where
        // turning the toggle *on* sets one spelling and *removes* the other.

        fn parse_header(entries: &str) -> Parser {
            let mut parser = Parser::default();
            let _ = parser.parse(&format!("= Title\n{entries}\n\nbody"));
            parser
        }

        #[test]
        fn header_notitle_entry_shows_title_when_showtitle_is_api_hard_unset() {
            // Issue #1148 (reopened): a hard-unset `showtitle` lock
            // (`Options::unset("showtitle")`) combined with an unrelated
            // document `:!notitle:` entry must still resolve to showing the
            // title end-to-end (parity oracle: `test/document_test.rb`,
            // "should be able to enable doctitle for embedded document",
            // case `[{ 'showtitle' => false }, [':!notitle:']]`).
            let mut parser = Parser::default().with_intrinsic_attribute_bool(
                "showtitle",
                false,
                ModificationContext::ApiOnly,
            );
            let _ = parser.parse("= Document Title\n:!notitle:\n\nbody\n");

            assert!(parser.resolve_show_title(false));
        }

        #[test]
        fn header_showtitle_entry_shows_title_when_notitle_is_api_hard_unset() {
            // Issue #1148 (reopened): a hard-unset `notitle` lock
            // (`Options::unset("notitle")`) combined with an unrelated
            // document `:!showtitle:` entry must still resolve to showing the
            // title -- this was a regression from 0.29.15 introduced while
            // fixing the case above (parity oracle: same Ruby test, case
            // `[{ 'notitle' => nil }, [':!showtitle:']]`).
            let mut parser = Parser::default().with_intrinsic_attribute_bool(
                "notitle",
                false,
                ModificationContext::ApiOnly,
            );
            let _ = parser.parse("= Document Title\n:!showtitle:\n\nbody\n");

            assert!(parser.resolve_show_title(false));
        }

        #[test]
        fn header_showtitle_set_unsets_notitle() {
            // `:showtitle:` => notitle removed (absent).
            let parser = parse_header(":showtitle:");
            assert_eq!(parser.attribute_value("showtitle"), InterpretedValue::Set);
            assert!(!parser.has_attribute("notitle"));
        }

        #[test]
        fn header_showtitle_unset_sets_notitle() {
            // `:!showtitle:` => notitle set.
            let parser = parse_header(":!showtitle:");
            assert!(!parser.is_attribute_set("showtitle"));
            assert_eq!(parser.attribute_value("notitle"), InterpretedValue::Set);
            assert!(parser.is_attribute_set("notitle"));
        }

        #[test]
        fn header_notitle_set_unsets_showtitle() {
            // `:notitle:` => showtitle removed (absent).
            let parser = parse_header(":notitle:");
            assert_eq!(parser.attribute_value("notitle"), InterpretedValue::Set);
            assert!(!parser.has_attribute("showtitle"));
        }

        #[test]
        fn header_notitle_unset_sets_showtitle() {
            // `:!notitle:` => showtitle set. This is the case called out in the
            // issue: a consumer keying off `showtitle` now sees a signal.
            let parser = parse_header(":!notitle:");
            assert!(!parser.is_attribute_set("notitle"));
            assert_eq!(parser.attribute_value("showtitle"), InterpretedValue::Set);
            assert!(parser.is_attribute_set("showtitle"));
        }

        #[test]
        fn last_assignment_wins() {
            // Each assignment rewrites the partner, so whichever is assigned
            // last decides the resolved toggle.
            let parser = parse_header(":notitle:\n:showtitle:");
            assert_eq!(parser.attribute_value("showtitle"), InterpretedValue::Set);
            assert!(!parser.has_attribute("notitle"));

            let parser = parse_header(":showtitle:\n:notitle:");
            assert_eq!(parser.attribute_value("notitle"), InterpretedValue::Set);
            assert!(!parser.has_attribute("showtitle"));
        }

        #[test]
        fn body_assignment_is_linked() {
            // A body attribute entry links the partner just as a header entry
            // does.
            let mut parser = Parser::default();
            let _ = parser.parse("= Title\n\nintro\n\n:notitle:\n\nmore");
            assert_eq!(parser.attribute_value("notitle"), InterpretedValue::Set);
            assert!(!parser.has_attribute("showtitle"));
        }

        #[test]
        fn api_assignment_is_linked() {
            // Setting either attribute via the API links the partner, matching
            // Asciidoctor's `attributes: { 'notitle!' => '' }` etc.
            let parser = Parser::default().with_intrinsic_attribute_bool(
                "notitle",
                true,
                ModificationContext::Anywhere,
            );
            assert_eq!(parser.attribute_value("notitle"), InterpretedValue::Set);
            assert!(!parser.has_attribute("showtitle"));

            let parser = Parser::default().with_intrinsic_attribute_bool(
                "notitle",
                false,
                ModificationContext::Anywhere,
            );
            assert!(!parser.is_attribute_set("notitle"));
            assert_eq!(parser.attribute_value("showtitle"), InterpretedValue::Set);
        }

        #[test]
        fn turning_the_toggle_on_leaves_no_partner_tombstone() {
            // `:notitle:` removes `showtitle` outright rather than leaving an
            // unset tombstone, so a `{showtitle}` reference stays literal (as
            // it would with the attribute absent) instead of
            // resolving to an empty string. This guards the
            // interaction flagged in review.
            let parser = parse_header(":notitle:");
            assert!(!parser.has_attribute("showtitle"));

            let mut parser = Parser::default();
            let doc = parser.parse("= Title\n:notitle:\n\n{showtitle}");
            let block = doc.child_blocks().next().unwrap();
            let Block::Simple(simple_block) = block else {
                panic!("expected a simple block");
            };
            assert_eq!(simple_block.content().rendered(), "{showtitle}");
        }

        #[test]
        fn unrelated_attributes_are_untouched() {
            // A document that never assigns either spelling leaves both absent
            // — the linkage is a no-op for every other attribute.
            let parser = parse_header(":sectnums:");
            assert!(!parser.has_attribute("notitle"));
            assert!(!parser.has_attribute("showtitle"));
        }

        #[test]
        fn header_notitle_does_not_override_api_locked_showtitle() {
            // An API-locked `showtitle` must win over a header `:notitle:`
            // entry -- the linkage must not use the partner update as a back
            // door around the lock.
            let mut parser = Parser::default().with_intrinsic_attribute_bool(
                "showtitle",
                true,
                ModificationContext::ApiOnly,
            );
            let _ = parser.parse("= Doc\n:notitle:\n\nBody.");

            assert_eq!(parser.attribute_value("showtitle"), InterpretedValue::Set);
            assert!(parser.is_attribute_set("showtitle"));
            assert!(parser.resolve_show_title(false));

            // The conflicting `:notitle:` entry must be rejected outright,
            // not just have its partner-sync side effect skipped --
            // otherwise a direct probe of `notitle` (e.g. `ifdef::notitle[]`)
            // would see the raw document value instead of staying consistent
            // with the `showtitle` lock, as Asciidoctor does.
            assert!(!parser.has_attribute("notitle"));
        }

        #[test]
        fn header_unset_notitle_entry_also_rejected_when_showtitle_is_api_locked() {
            // The rejection applies to any conflicting `notitle` write, not
            // just a `Set` one: an explicit `:!notitle:` unset entry must not
            // create a `notitle` tombstone either, since that would still make
            // a direct `ifdef::notitle[]` probe diverge from the lock.
            let mut parser = Parser::default().with_intrinsic_attribute_bool(
                "showtitle",
                true,
                ModificationContext::ApiOnly,
            );
            let _ = parser.parse("= Doc\n:!notitle:\n\nBody.");

            assert_eq!(parser.attribute_value("showtitle"), InterpretedValue::Set);
            assert!(!parser.has_attribute("notitle"));
        }

        #[test]
        fn header_unset_notitle_entry_applies_when_showtitle_is_api_hard_unset() {
            // Issue #1143: hard-unsetting `showtitle` via the API (`ApiOnly`
            // lock to `Unset`, e.g. `Options::unset("showtitle")`) only
            // prevents the document from turning `showtitle` on -- it does
            // not by itself mean "hide the title" the way a locked `Set`
            // does (see `header_unset_notitle_entry_also_rejected_when_
            // showtitle_is_api_locked` above, which covers that `Set` case).
            // Since `notitle` itself carries no lock here, the document's
            // own `:!notitle:` entry should apply normally and the title
            // should show, matching Asciidoctor (parity oracle:
            // `test/document_test.rb`, "should be able to enable doctitle
            // for embedded document", case `[{ 'showtitle' => false },
            // [':!notitle:']]`).
            let mut parser = Parser::default().with_intrinsic_attribute_bool(
                "showtitle",
                false,
                ModificationContext::ApiOnly,
            );
            let _ = parser.parse("= Doc\n:!notitle:\n\nBody.");

            assert!(!parser.is_attribute_set("showtitle"));
            assert!(parser.has_attribute("notitle"));
            assert!(!parser.is_attribute_set("notitle"));
            assert!(parser.resolve_show_title(false));
        }

        #[test]
        fn api_hard_unset_of_showtitle_plants_an_unlocked_notitle_mirror() {
            // Issue #1148: a single-sided hard API unset -- no document
            // entry for either spelling at all -- must still keep the pair
            // mirrored, restoring the 0.29.15 behavior that #1145's blanket
            // `ApiOnly` skip regressed. A downstream consumer that reads
            // `notitle` directly (e.g. `ifdef::notitle[]`, or a renderer
            // checking the raw attribute instead of resolving the toggle via
            // `resolve_show_title`) needs to see it too.
            let parser = Parser::default().with_intrinsic_attribute_bool(
                "showtitle",
                false,
                ModificationContext::ApiOnly,
            );

            assert!(parser.has_attribute("notitle"));
            assert!(parser.is_attribute_set("notitle"));

            // Unlike the pre-#1143 behavior, the mirrored value is not
            // itself locked: a later document entry for `notitle` can still
            // override it (see
            // `header_unset_notitle_entry_applies_when_showtitle_is_api_hard_unset`
            // above, which exercises exactly that).
        }

        #[test]
        fn api_hard_unset_of_notitle_plants_an_unlocked_showtitle_mirror() {
            // Mirror of the above, in the other direction -- the exact repro
            // from issue #1148 (`Options::unset("notitle")`, no document
            // entries): the title should show, and a consumer reading
            // `showtitle` directly should see it `Set`.
            let parser = Parser::default().with_intrinsic_attribute_bool(
                "notitle",
                false,
                ModificationContext::ApiOnly,
            );

            assert!(!parser.is_attribute_set("notitle"));
            assert!(parser.has_attribute("showtitle"));
            assert!(parser.is_attribute_set("showtitle"));
            assert!(parser.resolve_show_title(false));
        }

        #[test]
        fn header_showtitle_does_not_override_api_locked_notitle() {
            // Same as above, in the opposite direction: a header `:showtitle:`
            // entry is itself unlocked (only `notitle` was API-locked), so the
            // direct write is permitted -- but its partner-update side effect
            // must not clobber the API-locked `notitle` value.
            let mut parser = Parser::default().with_intrinsic_attribute_bool(
                "notitle",
                true,
                ModificationContext::ApiOnly,
            );
            let _ = parser.parse("= Doc\n:showtitle:\n\nBody.");

            assert_eq!(parser.attribute_value("notitle"), InterpretedValue::Set);
            assert!(parser.is_attribute_set("notitle"));

            // `showtitle` itself was never locked, so the direct write stands,
            // and per its documented precedence over `notitle` it decides the
            // resolved visibility here -- that precedence rule is unrelated to
            // the API lock on `notitle`'s raw value, which this test guards.
            assert!(parser.resolve_show_title(false));
        }

        #[test]
        fn body_notitle_does_not_override_api_locked_showtitle() {
            // The lock is enforced from the document body too, not just the
            // header.
            let mut parser = Parser::default().with_intrinsic_attribute_bool(
                "showtitle",
                true,
                ModificationContext::ApiOnly,
            );
            let _ = parser.parse("= Doc\n\nintro\n\n:notitle:\n\nmore");

            assert_eq!(parser.attribute_value("showtitle"), InterpretedValue::Set);
            assert!(parser.is_attribute_set("showtitle"));

            // Rejected outright, same as the header case.
            assert!(!parser.has_attribute("notitle"));
        }

        #[test]
        fn header_notitle_does_not_override_document_body_locked_showtitle() {
            // `ApiOrDocumentBody` permits only a *body* write, so a header
            // `:notitle:` entry must not be able to use the linkage to reach
            // an `ApiOrDocumentBody`-locked `showtitle` either -- not just an
            // `ApiOnly` one.
            let mut parser = Parser::default().with_intrinsic_attribute_bool(
                "showtitle",
                true,
                ModificationContext::ApiOrDocumentBody,
            );
            let _ = parser.parse("= Doc\n:notitle:\n\nBody.");

            assert_eq!(parser.attribute_value("showtitle"), InterpretedValue::Set);
            assert!(parser.is_attribute_set("showtitle"));

            // Rejected outright, same as the `ApiOnly` case.
            assert!(!parser.has_attribute("notitle"));
        }

        #[test]
        fn body_showtitle_does_not_override_header_locked_notitle() {
            // `ApiOrHeader` permits only the API or a *header* write, so a
            // body `:showtitle:` entry must not be able to use the linkage to
            // reach an `ApiOrHeader`-locked `notitle`.
            let mut parser = Parser::default().with_intrinsic_attribute_bool(
                "notitle",
                true,
                ModificationContext::ApiOrHeader,
            );
            let _ = parser.parse("= Doc\n\nintro\n\n:showtitle:\n\nmore");

            assert_eq!(parser.attribute_value("notitle"), InterpretedValue::Set);
            assert!(parser.is_attribute_set("notitle"));
        }

        #[test]
        fn api_reassignment_still_updates_locked_partner() {
            // The partner lock is enforced only against a *document*
            // assignment; a later API call is always permitted to override an
            // earlier one (including the partner it previously set), matching
            // the "last call wins" contract of `with_intrinsic_attribute*`.
            let parser = Parser::default()
                .with_intrinsic_attribute_bool("showtitle", true, ModificationContext::ApiOnly)
                .with_intrinsic_attribute_bool("notitle", true, ModificationContext::ApiOnly);

            assert_eq!(parser.attribute_value("notitle"), InterpretedValue::Set);
            assert!(!parser.has_attribute("showtitle"));
        }
    }

    mod derived_backend_family_attrs {
        use crate::{
            document::InterpretedValue,
            parser::{AttributeValue, ModificationContext, Parser},
        };

        #[test]
        fn tracks_the_active_doctype() {
            let mut parser = Parser::default();

            // The default doctype is `article`, so only its derived attribute
            // is defined (to an empty value).
            assert_eq!(
                parser.attribute_value("backend-html5-doctype-article"),
                InterpretedValue::Value(String::new())
            );
            assert_eq!(
                parser.attribute_value("backend-html5-doctype-book"),
                InterpretedValue::Unset
            );

            // Forcing a new doctype moves the derived attribute with it.
            parser.force_doctype("book");
            assert_eq!(
                parser.attribute_value("backend-html5-doctype-book"),
                InterpretedValue::Value(String::new())
            );
            assert_eq!(
                parser.attribute_value("backend-html5-doctype-article"),
                InterpretedValue::Unset
            );
        }

        #[test]
        fn defines_no_derived_attr_when_doctype_is_not_a_value() {
            let mut parser = Parser::default();

            // The default article derived attribute starts out defined.
            assert_eq!(
                parser.attribute_value("backend-html5-doctype-article"),
                InterpretedValue::Value(String::new())
            );

            // Shadow the built-in `doctype` default with an explicit unset
            // tombstone. With `doctype` no longer resolving to a `Value`, no
            // derived attribute is synthesized for any doctype.
            parser.attribute_values.insert(
                "doctype".to_string(),
                AttributeValue {
                    modification_context: ModificationContext::Anywhere,
                    silent_when_locked: false,
                    value: InterpretedValue::Unset,
                },
            );

            assert_eq!(parser.attribute_value("doctype"), InterpretedValue::Unset);
            assert_eq!(
                parser.attribute_value("backend-html5-doctype-article"),
                InterpretedValue::Unset
            );
        }

        #[test]
        fn document_header_cannot_assign_a_derived_doctype_flag() {
            // The `backend-html5-doctype-*` namespace is a read-only intrinsic,
            // so a document header assignment to it is ignored: the flag for
            // the (inactive) `book` doctype stays undefined rather
            // than taking the assigned value, so it cannot later
            // shadow the intrinsic.
            let mut parser = Parser::default();
            let _doc = parser.parse("= Title\n:backend-html5-doctype-book: custom\n\nbody");

            assert_eq!(
                parser.attribute_value("backend-html5-doctype-book"),
                InterpretedValue::Unset
            );
        }

        #[test]
        fn default_backend_family_is_materialized() {
            let parser = Parser::default();

            // The default backend is `html5`; its whole derived family resolves
            // to queryable document attributes (empty-valued flags plus the
            // `backend` / `basebackend` / `filetype` values).
            for (name, value) in [
                ("backend", "html5"),
                ("backend-html5", ""),
                ("basebackend", "html"),
                ("basebackend-html", ""),
                ("filetype", "html"),
                ("filetype-html", ""),
                ("doctype-article", ""),
                ("backend-html5-doctype-article", ""),
                ("basebackend-html-doctype-article", ""),
            ] {
                assert!(parser.has_attribute(name), "missing {name:?}");
                assert!(parser.is_attribute_set(name), "not set: {name:?}");
                assert_eq!(
                    parser.attribute_value(name),
                    InterpretedValue::Value(value.to_string()),
                    "unexpected value for {name:?}"
                );
            }
        }

        #[test]
        fn family_tracks_a_non_html_backend() {
            // Setting a different backend re-derives the whole family from it
            // (basebackend strips the trailing digits, filetype maps through
            // the Asciidoctor extension table), and the inactive
            // `html5` flags fall away.
            let doc = Parser::default().parse(":backend: docbook5\n\nbody");

            assert_eq!(
                doc.attribute_value("backend"),
                InterpretedValue::Value("docbook5".to_string())
            );
            assert_eq!(
                doc.attribute_value("basebackend"),
                InterpretedValue::Value("docbook".to_string())
            );
            assert_eq!(
                doc.attribute_value("filetype"),
                InterpretedValue::Value("xml".to_string())
            );
            assert!(doc.has_attribute("backend-docbook5"));
            assert!(doc.has_attribute("basebackend-docbook"));
            assert!(doc.has_attribute("backend-docbook5-doctype-article"));

            // The derived values report as set through the post-parse
            // `Document` (snapshot) reader, not just the live parser.
            assert!(doc.is_attribute_set("basebackend"));
            assert!(doc.is_attribute_set("filetype"));

            // The html5 flags are no longer active.
            assert!(!doc.has_attribute("backend-html5"));
            assert!(!doc.has_attribute("basebackend-html"));
            assert!(!doc.has_attribute("backend-html5-doctype-article"));
        }

        #[test]
        fn derived_value_and_flag_attributes_are_read_only() {
            // `basebackend` / `filetype` and the derived flag namespace are
            // read-only intrinsics; a document assignment is silently ignored
            // and the synthesized value stands.
            let doc = Parser::default().parse(
                ":basebackend: custom\n:filetype: custom\n:backend-html5: custom\n:doctype-article: custom\n\nbody",
            );

            assert_eq!(
                doc.attribute_value("basebackend"),
                InterpretedValue::Value("html".to_string())
            );
            assert_eq!(
                doc.attribute_value("filetype"),
                InterpretedValue::Value("html".to_string())
            );
            assert_eq!(
                doc.attribute_value("backend-html5"),
                InterpretedValue::Value(String::new())
            );
            assert_eq!(
                doc.attribute_value("doctype-article"),
                InterpretedValue::Value(String::new())
            );
        }

        #[test]
        fn custom_prefixed_flags_stay_assignable() {
            // Author-defined attributes that share a derived-family prefix but
            // name no active flag (and are not the doctype-keyed namespace) are
            // kept, not swallowed by the read-only reservation, so they stay
            // visible to `ifdef` / attribute references — matching Asciidoctor.
            let doc = Parser::default().parse(
                ":backend-custom: enabled\n:basebackend-custom: on\n:filetype-custom: yes\n:doctype-draft: 1\n\nbody",
            );

            for (name, value) in [
                ("backend-custom", "enabled"),
                ("basebackend-custom", "on"),
                ("filetype-custom", "yes"),
                ("doctype-draft", "1"),
            ] {
                assert!(doc.has_attribute(name), "missing {name:?}");
                assert_eq!(
                    doc.attribute_value(name),
                    InterpretedValue::Value(value.to_string()),
                    "unexpected value for {name:?}"
                );
            }
        }

        #[test]
        fn unset_backend_makes_the_family_absent() {
            // Explicitly unsetting `backend` leaves nothing to derive from, so
            // `basebackend` / `filetype` and the backend-keyed flags are absent
            // rather than resolving to empty traits or degenerate `backend-` /
            // `filetype-` names.
            let doc = Parser::default().parse(":backend!:\n\nbody");

            assert_eq!(doc.attribute_value("backend"), InterpretedValue::Unset);
            for name in ["basebackend", "filetype"] {
                assert!(!doc.has_attribute(name), "unexpectedly present: {name:?}");
                assert!(!doc.is_attribute_set(name), "unexpectedly set: {name:?}");
                assert_eq!(doc.attribute_value(name), InterpretedValue::Unset);
            }

            // No degenerate empty-suffix flags, and the html5 flags are gone.
            for name in [
                "backend-",
                "basebackend-",
                "filetype-",
                "backend-html5",
                "basebackend-html",
            ] {
                assert!(!doc.has_attribute(name), "unexpectedly present: {name:?}");
            }

            // The doctype-only flag does not depend on `backend`, so it
            // remains.
            assert!(doc.has_attribute("doctype-article"));
        }
    }

    mod docname {
        use crate::{Parser, parser::ModificationContext};

        #[test]
        fn none_without_primary_file_name() {
            assert_eq!(Parser::default().docname(), None);
        }

        #[test]
        fn explicit_attribute_takes_precedence() {
            // An explicitly-set `docname` attribute is the source of truth,
            // even when no primary file name has been supplied.
            assert_eq!(
                Parser::default()
                    .with_intrinsic_attribute("docname", "test", ModificationContext::ApiOnly)
                    .docname()
                    .as_deref(),
                Some("test")
            );
        }

        #[test]
        fn explicit_attribute_overrides_primary_file_name() {
            // When both are present, the attribute wins and is returned
            // verbatim (no directory/extension stripping),
            // mirroring Asciidoctor's `doc.attributes['docname']`
            // being the single source of truth.
            assert_eq!(
                Parser::default()
                    .with_primary_file_name("mydoc.adoc")
                    .with_intrinsic_attribute("docname", "other", ModificationContext::ApiOnly)
                    .docname()
                    .as_deref(),
                Some("other")
            );
        }

        #[test]
        fn strips_directory_and_extension() {
            assert_eq!(
                Parser::default()
                    .with_primary_file_name("mydoc.adoc")
                    .docname()
                    .as_deref(),
                Some("mydoc")
            );
            assert_eq!(
                Parser::default()
                    .with_primary_file_name("docs/guide/mydoc.adoc")
                    .docname()
                    .as_deref(),
                Some("mydoc")
            );

            // A Windows-style separator is handled too, since the primary file
            // name may be supplied on either platform.
            assert_eq!(
                Parser::default()
                    .with_primary_file_name(r"docs\guide\mydoc.adoc")
                    .docname()
                    .as_deref(),
                Some("mydoc")
            );
        }

        #[test]
        fn keeps_name_with_no_extension() {
            assert_eq!(
                Parser::default()
                    .with_primary_file_name("README")
                    .docname()
                    .as_deref(),
                Some("README")
            );
        }

        #[test]
        fn none_when_path_has_no_file_component() {
            // A primary file name that ends in a separator has an empty base
            // name, which yields no document name.
            assert_eq!(
                Parser::default()
                    .with_primary_file_name("docs/guide/")
                    .docname(),
                None
            );
        }

        #[test]
        fn leading_dot_name_is_kept_whole() {
            // A leading-dot name (e.g. `.adoc`) is treated as a dotfile with no
            // extension and kept whole, matching Ruby's
            // `File.basename(".adoc", ".*")`.
            assert_eq!(
                Parser::default()
                    .with_primary_file_name(".adoc")
                    .docname()
                    .as_deref(),
                Some(".adoc")
            );
        }
    }

    mod counter {
        use super::super::next_counter_value;
        use crate::{document::InterpretedValue, tests::prelude::*};

        #[test]
        fn next_counter_value_integer() {
            assert_eq!(next_counter_value("1"), "2");
            assert_eq!(next_counter_value("9"), "10");
            assert_eq!(next_counter_value("0"), "1");
            assert_eq!(next_counter_value("-1"), "0");
        }

        #[test]
        fn next_counter_value_non_canonical_integer_is_advanced_as_a_string() {
            // A leading zero (or sign) does not round-trip through integer
            // parsing, so it is advanced like a string instead.
            assert_eq!(next_counter_value("07"), "08");
            assert_eq!(next_counter_value("+5"), "+6");

            // A leading-zero value still carries digit-to-digit like a string.
            assert_eq!(next_counter_value("09"), "10");
            assert_eq!(next_counter_value("099"), "100");
        }

        #[test]
        fn next_counter_value_saturates_at_i64_max() {
            // A counter pinned at `i64::MAX` stays there rather than panicking
            // (debug) or wrapping (release).
            let max = i64::MAX.to_string();
            assert_eq!(next_counter_value(&max), max);
        }

        #[test]
        fn next_counter_value_characters() {
            assert_eq!(next_counter_value("a"), "b");
            assert_eq!(next_counter_value("A"), "B");
            assert_eq!(next_counter_value("z"), "aa");
            assert_eq!(next_counter_value("Z"), "AA");
            assert_eq!(next_counter_value("az"), "ba");
            assert_eq!(next_counter_value("zz"), "aaa");
            assert_eq!(next_counter_value("Zz"), "AAa");
        }

        #[test]
        fn next_counter_value_trailing_non_alphanumeric() {
            // The right-most alphanumeric is incremented; trailing punctuation
            // is left in place.
            assert_eq!(next_counter_value("a)"), "b)");
        }

        #[test]
        fn next_counter_value_no_alphanumeric() {
            // With nothing alphanumeric to carry, the final code point
            // advances.
            assert_eq!(next_counter_value("{"), "|");
        }

        #[test]
        fn counter_defaults_to_one() {
            let p = Parser::default();
            assert_eq!(p.counter("x", None), "1");
            assert_eq!(p.counter("x", None), "2");
            assert_eq!(
                p.attribute_value("x"),
                InterpretedValue::Value("2".to_string())
            );
            assert!(p.has_attribute("x"));
            assert!(p.is_attribute_set("x"));
        }

        #[test]
        fn counter_seed_used_only_while_unset() {
            let p = Parser::default();
            assert_eq!(p.counter("c", Some("A")), "A");

            // Once set, a later seed is ignored.
            assert_eq!(p.counter("c", Some("Q")), "B");
        }

        #[test]
        fn counter_empty_seed_starts_empty() {
            // Asciidoctor's `Document#counter` takes any seed it is given,
            // the empty one included; the next advance finds an empty value
            // and starts over at `1`.
            let p = Parser::default();
            assert_eq!(p.counter("c", Some("")), "");
            assert_eq!(
                p.attribute_value("c"),
                InterpretedValue::Value(String::new())
            );
            assert_eq!(p.counter("c", Some("")), "");
            assert_eq!(p.counter("c", None), "1");
        }
    }

    /// Coverage for the time-dependent document attributes (`docdate`,
    /// `doctime`, `docdatetime`, `docyear`, and their `local*` siblings) that
    /// is *not* a direct port of Asciidoctor's Ruby tests: the injectable
    /// clock ([`Parser::with_reference_time`] /
    /// [`Parser::with_input_mtime`]), and resolution *during* a parse (a
    /// `{docdate}` reference or an `ifdef::docdate[]` directive) rather
    /// than off the finished document.
    ///
    /// The direct Ruby ports live alongside the vendored suite in
    /// `tests/asciidoctor_rb/document_test.rs`.
    mod datetime_attributes {
        use crate::{parser::ReferenceTime, tests::prelude::*};

        #[test]
        fn pins_local_attributes_with_reference_time() {
            // The injectable clock (this crate's stable-output mechanism) pins
            // the `local*` attributes, which Asciidoctor derives from
            // `::Time.now`.
            let doc = Parser::default()
                .with_reference_time(ReferenceTime::from_local(2019, 1, 2, 3, 4, 5, 6 * 3600))
                .parse("");

            assert_eq!(
                doc.attribute_value("localdate"),
                InterpretedValue::Value("2019-01-02")
            );
            assert_eq!(
                doc.attribute_value("localyear"),
                InterpretedValue::Value("2019")
            );
            assert_eq!(
                doc.attribute_value("localtime"),
                InterpretedValue::Value("03:04:05 +0600")
            );
            assert_eq!(
                doc.attribute_value("localdatetime"),
                InterpretedValue::Value("2019-01-02 03:04:05 +0600")
            );
        }

        #[test]
        fn resolves_date_attributes_referenced_in_the_document_body() {
            // A `{docdate}` reference resolves the attribute on demand through
            // the parser (during substitution), not off the finished document
            // snapshot.
            let doc = Parser::default()
                .with_reference_time(ReferenceTime::from_unix_timestamp(1_420_106_400))
                .parse("docdate={docdate} docyear={docyear} docdatetime={docdatetime}");

            assert_eq!(
                rendered_paragraphs(&doc),
                vec![
                    "docdate=2015-01-01 docyear=2015 docdatetime=2015-01-01 10:00:00 UTC"
                        .to_string()
                ]
            );
        }

        #[test]
        fn conditional_directive_sees_a_computed_date_attribute() {
            // `ifdef` queries `is_attribute_set`, which must report the
            // computed `docdate` as set.
            let doc = Parser::default()
                .with_reference_time(ReferenceTime::from_unix_timestamp(1_420_106_400))
                .parse("ifdef::docdate[present]");

            assert_eq!(rendered_paragraphs(&doc), vec!["present".to_string()]);
        }

        #[test]
        fn an_explicit_doctime_feeds_the_computed_docdatetime() {
            // An explicit `doctime` (a stored value) supplies the time portion
            // of the computed `docdatetime`, both when referenced in the body
            // and when read off the document.
            let mut parser = Parser::default()
                .with_reference_time(ReferenceTime::from_unix_timestamp(1_420_106_400))
                .with_intrinsic_attribute(
                    "doctime",
                    "09:09:09-0500",
                    ModificationContext::ApiOrHeader,
                );
            let doc = parser.parse("at {docdatetime}");

            assert_eq!(
                rendered_paragraphs(&doc),
                vec!["at 2015-01-01 09:09:09-0500".to_string()]
            );
            assert_eq!(
                doc.attribute_value("docdatetime"),
                InterpretedValue::Value("2015-01-01 09:09:09-0500")
            );
        }

        #[test]
        fn an_unset_doctime_falls_back_to_the_reference_time() {
            // An explicitly unset `doctime` is treated as absent, so
            // `docdatetime` falls back to the reference instant's time.
            let mut parser = Parser::default()
                .with_reference_time(ReferenceTime::from_unix_timestamp(1_420_106_400))
                .with_intrinsic_attribute_bool("doctime", false, ModificationContext::ApiOrHeader);
            let doc = parser.parse("at {docdatetime}");

            assert_eq!(
                rendered_paragraphs(&doc),
                vec!["at 2015-01-01 10:00:00 UTC".to_string()]
            );
            assert_eq!(
                doc.attribute_value("docdatetime"),
                InterpretedValue::Value("2015-01-01 10:00:00 UTC")
            );
        }

        #[test]
        fn a_value_less_doctime_reads_as_an_empty_time() {
            // A value-less `doctime` (set, but with no value) contributes an
            // empty time, leaving a trailing space in the computed
            // `docdatetime`.
            let mut parser = Parser::default()
                .with_reference_time(ReferenceTime::from_unix_timestamp(1_420_106_400))
                .with_intrinsic_attribute_bool("doctime", true, ModificationContext::ApiOrHeader);
            let doc = parser.parse("x{docdatetime}x");

            assert_eq!(rendered_paragraphs(&doc), vec!["x2015-01-01 x".to_string()]);
            assert_eq!(
                doc.attribute_value("docdatetime"),
                InterpretedValue::Value("2015-01-01 ")
            );
        }
    }

    // Crate-native `skip-front-matter` cases (no Asciidoctor analog) covering
    // edge conditions beyond the reader-suite ports in
    // `tests::asciidoctor_rb::reader_test`. See [`Parser::skip_front_matter`].
    mod skip_front_matter {
        use crate::tests::prelude::*;

        #[test]
        fn crlf_line_endings() {
            // The front-matter delimiters are matched after a CRLF line ending
            // is stripped, and the captured `front-matter` value is likewise
            // chomped, so a document with `\r\n` line endings is handled the
            // same as one with bare `\n`.
            let doc = Parser::default()
                .with_intrinsic_attribute_bool(
                    "skip-front-matter",
                    true,
                    ModificationContext::ApiOnly,
                )
                .parse("---\r\nlayout: post\r\ntitle: Document Title\r\n---\r\n= Document Title\r\nAuthor Name\r\n\r\npreamble\r\n");

            assert_eq!(
                doc.attribute_value("front-matter"),
                InterpretedValue::Value("layout: post\ntitle: Document Title")
            );
            assert_eq!(doc.header().title(), Some("Document Title"));
            assert_eq!(doc.header().title_source().unwrap().line(), 5);
        }

        #[test]
        fn first_line_is_not_a_delimiter() {
            // With `skip-front-matter` set but no opening `---` on the first
            // line, there is nothing to skip: the document parses normally and
            // no `front-matter` attribute is recorded.
            let doc = Parser::default()
                .with_intrinsic_attribute_bool(
                    "skip-front-matter",
                    true,
                    ModificationContext::ApiOnly,
                )
                .parse("= Document Title\nAuthor Name\n\npreamble\n");

            assert_eq!(doc.attribute_value("front-matter"), InterpretedValue::Unset);
            assert_eq!(doc.header().title(), Some("Document Title"));
            assert_eq!(doc.header().title_source().unwrap().line(), 1);
        }
    }
}
