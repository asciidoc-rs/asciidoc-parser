use std::{borrow::Cow, sync::LazyLock};

use regex::{Captures, Regex, Replacer};

use crate::{
    Parser, Span,
    attributes::element_attribute::{SplicedValueEscaping, escape_masked_piece_bytes},
    content::{Content, SubstitutionGroup},
    document::InterpretedValue,
    parser::{
        ExpansionCharge, InlineRenderer, RenderContext, SpecialCharacter, attribute_lookup_name,
    },
    strings::CowStr,
    warnings::WarningKind,
};

/// Each substitution type replaces characters, markup, attribute references,
/// and macros in text with the appropriate output for a given converter. When a
/// document is processed, up to six substitution types may be carried out
/// depending on the block or inline element’s assigned substitution group. The
/// built-in substitution groups run their steps in the order in which this
/// enum's variants are declared. A [`Custom`] group runs its steps in the order
/// it lists them; see [`SubstitutionGroup::steps`] for the order a given group
/// uses.
///
/// This enum is `non_exhaustive`: further substitution steps may be recognized
/// as the parser grows, so a host matching on it needs a catch-all arm.
///
/// [`Custom`]: crate::content::SubstitutionGroup::Custom
/// [`SubstitutionGroup::steps`]: crate::content::SubstitutionGroup::steps
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
#[non_exhaustive]
pub enum SubstitutionStep {
    /// Searches for three characters (`<`, `>`, `&`) and replaces them with
    /// their named character references.
    SpecialCharacters,

    /// Replacement of formatting markup on inline elements.
    Quotes,

    /// Replacement of attribute references by the values they reference.
    AttributeReferences,

    /// Replaces textual characters such as marks, arrows, and dashes and
    /// replaces them with the decimal format of their Unicode code point, i.e.,
    /// a numeric character reference.
    CharacterReplacements,

    /// Replaces a macro’s content with the appropriate built-in and
    /// user-defined configuration.
    Macros,

    /// Replaces the line break character, `+` with a line-end marker.
    PostReplacement,

    /// Processes callouts in literal, listing, and source blocks.
    Callouts,
}

/// Runs the special-characters substitution directly over `content.rendered`,
/// escaping `<`, `>`, and `&`.
///
/// This is the narrow, non-tree entry point for a caller that has a bare
/// string fragment rather than real inline content to substitute — an
/// author-line piece, for instance — and wants exactly this one step's output
/// with no tree built. Every other step is a node transducer in
/// [`inline_builder`](crate::content::inline_builder), reached through
/// [`SubstitutionGroup::apply`](super::SubstitutionGroup); special characters
/// and [`apply_attributes`] are the only two steps with a standalone
/// string-based implementation left, because they're the only two a caller
/// still needs this way.
pub(crate) fn apply_special_characters(
    content: &mut Content<'_>,
    renderer: &dyn InlineRenderer,
    context: &RenderContext,
) {
    if !content.rendered.contains(['<', '>', '&']) {
        return;
    }

    let replacer = SpecialCharacterReplacer { renderer, context };

    // The guard above guarantees at least one of `<`, `>`, `&` is present, so
    // `replace_all` always rewrites the text and returns `Cow::Owned`, which
    // `into_owned` then unwraps without copying. Seeding a working buffer with
    // `to_string()` first would be a second, wholly redundant heap allocation.
    // (A `Cow::Borrowed` cannot occur here; were it ever to, `into_owned` would
    // clone the unchanged text, which is still correct.)
    let rendered = SPECIAL_CHARS
        .replace_all(content.rendered.as_ref(), replacer)
        .into_owned();

    content.rendered = rendered.into();
}

static SPECIAL_CHARS: LazyLock<Regex> = LazyLock::new(|| {
    #[allow(clippy::unwrap_used)]
    Regex::new("[<>&]").unwrap()
});

#[derive(Debug)]
struct SpecialCharacterReplacer<'r> {
    renderer: &'r dyn InlineRenderer,
    context: &'r RenderContext,
}

impl Replacer for SpecialCharacterReplacer<'_> {
    fn replace_append(&mut self, caps: &Captures<'_>, dest: &mut String) {
        // The SPECIAL_CHARS regex only matches '<', '>', and '&'. This sequence
        // is specifically constructed to avoid having any unreachable
        // code.
        let ch = &caps[0];

        if ch == "<" {
            self.renderer
                .render_special_character(SpecialCharacter::Lt, self.context, dest);
        } else if ch == ">" {
            self.renderer
                .render_special_character(SpecialCharacter::Gt, self.context, dest);
        } else if ch == "&" {
            self.renderer
                .render_special_character(SpecialCharacter::Ampersand, self.context, dest);
        }

        // No other cases _should_ occur, but if they do, we'll fail safely by
        // not writing anything into dest.
    }
}

pub(super) static ATTRIBUTE_REFERENCE: LazyLock<Regex> = LazyLock::new(|| {
    // Either a `counter`/`counter2` directive (group 2) with its `name[:seed]`
    // expression (group 3), or a plain attribute name (group 4). This mirrors
    // the `counter2?:` branch of Asciidoctor's `AttributeReferenceRx`.
    //
    // Groups 1 and 5 capture the optional escaping backslash before the opening
    // (`\{name}`) and closing (`{name\}`) brace, respectively; either one marks
    // the reference escaped. This mirrors Asciidoctor's
    // `(\\)?\{…(\\)?\}`, whose `$1`/`$4` capture the same two backslashes.
    //
    // The counter expression is matched non-greedily (`+?`) so a trailing
    // escape backslash (`{counter:n\}`) is left for group 5 rather than being
    // swallowed into the expression, again matching Asciidoctor's
    // `#{CC_ANY}+?`.
    //
    // The attribute-name class `\w` (Unicode `\p{Word}`) accepts any Unicode
    // word character, matching Asciidoctor's `#{CG_WORD}[#{CC_WORD}-]*`, so
    // references such as `{café}` and `{سمن}` resolve. It is the same class
    // used to recognize and sanitize an attribute-entry name (see
    // `is_word_char`), so a name and a reference to it always agree.
    #[allow(clippy::unwrap_used)]
    Regex::new(r#"(\\)?\{(?:(counter2?):([^{}]+?)|(\w[\w-]*))(\\)?\}"#).unwrap()
});

/// How the processor handles a reference to a missing attribute, controlled by
/// the [`attribute-missing`] document attribute.
///
/// [`attribute-missing`]: https://docs.asciidoctor.org/asciidoc/latest/attributes/unresolved-references/#missing
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum AttributeMissing {
    /// Leave the reference in place (the default).
    Skip,

    /// Drop the reference, but not the line that contains it.
    Drop,

    /// Drop the entire line on which the reference occurs.
    DropLine,

    /// Leave the reference in place and record a warning.
    Warn,
}

impl AttributeMissing {
    /// Resolves the `attribute-missing` setting from `parser`. An absent or
    /// unrecognized value falls back to [`Skip`](Self::Skip), matching
    /// Asciidoctor.
    pub(crate) fn from_parser(parser: &Parser) -> Self {
        match parser.attribute_value("attribute-missing").as_str() {
            Some("drop") => Self::Drop,
            Some("drop-line") => Self::DropLine,
            Some("warn") => Self::Warn,
            _ => Self::Skip,
        }
    }
}

/// Locates `attribute-missing=warn` warnings within a single line.
///
/// # Why a per-line, positional correlation
///
/// Attribute references are replaced during the *attributes* substitution,
/// which operates on [`Content::rendered`] — text that earlier steps (special
/// characters, quotes) have already transformed, and from which passthroughs
/// have been masked to placeholder tokens. A byte offset in that rendered text
/// therefore has no constant delta back to the original source `Span`, so a
/// warning cannot simply slice `content.original()` at the rendered offset.
///
/// The positional per-line correlation this once carried to recover a precise
/// span from a rendered offset is **retired**: block
/// content is substituted by the single-pass builder now, which recognizes
/// each reference against `'src` and hands its own node span to
/// [`record_builder_diagnostic`](crate::Parser) — the honest answer the
/// correlation only approximated.
///
/// What is left is the two shapes this replacer still serves, and neither
/// needs it:
///
/// - A haystack that **is** its own source text, which is the macro-target path
///   ([`substitute_attributes_in_macro_target`]): a match's own offsets are
///   source offsets, so the span is sliced directly (see
///   [`over_its_own_source`](Self::over_its_own_source)).
/// - A haystack rendered from somewhere else — an author line, a docinfo file,
///   a `Custom` group applied to a caller's string — where no source mapping
///   exists to recover and the warning names
///   [`fallback_source`](Self::fallback_source).
#[derive(Debug)]
struct AttributeReplacer<'p> {
    parser: &'p Parser,

    /// How to handle a reference to a missing attribute.
    mode: AttributeMissing,

    /// Source span used to locate a recorded warning when a precise
    /// per-reference span cannot be recovered. This is the whole content (or
    /// line/target) span — the coarse fallback described in the type-level
    /// docs.
    fallback_source: Span<'p>,

    /// Whether the haystack being replaced is exactly
    /// [`fallback_source`](Self::fallback_source)'s own text, so a match's
    /// offsets are source offsets and a warning can name the precise
    /// reference. See [`over_its_own_source`](Self::over_its_own_source).
    haystack_is_source: bool,

    /// Set to `true` when a (non-escaped) reference to a missing attribute is
    /// dropped, under either [`AttributeMissing::Drop`] or
    /// [`AttributeMissing::DropLine`], so the caller can drop the line: the
    /// whole line in `drop-line` mode, or a line the dropped reference left
    /// empty in `drop` mode (Asciidoctor's `reject_if_empty`).
    missing_on_line: bool,

    /// Whether a resolved value is escaped as it is spliced, because the
    /// haystack is **tokened** macro-bracket text. See
    /// [`SplicedValueEscaping`], and [`replace_append`](Self::replace_append)
    /// for why a resolved value is the only thing here that needs it.
    escaping: SplicedValueEscaping,
}

impl<'p> AttributeReplacer<'p> {
    /// Builds the replacer over a haystack rendered from somewhere other than
    /// `fallback_source` itself, so a recorded warning names that coarse span.
    fn new(
        parser: &'p Parser,
        mode: AttributeMissing,
        fallback_source: Span<'p>,
        escaping: SplicedValueEscaping,
    ) -> Self {
        Self {
            parser,
            mode,
            fallback_source,
            haystack_is_source: false,
            missing_on_line: false,
            escaping,
        }
    }

    /// Marks that the haystack being replaced **is** `fallback_source`'s own
    /// text, which lets a warning name the exact reference rather than the
    /// whole span: the match offsets the regex reports are source offsets.
    fn over_its_own_source(mut self) -> Self {
        self.haystack_is_source = true;
        self
    }

    /// Records this step's `attribute-missing` diagnostic — unless the
    /// single-pass builder is going to record it instead.
    ///
    /// One of the recognition diagnostics the tree-walk replay cannot carry:
    /// a dropped or warned-about reference leaves no node to hang a
    /// diagnostic on, so the builder records
    /// it at its own recognition site (see
    /// [`apply_attribute_references`](crate::content::inline_builder)) and it
    /// is carried onto the real parser afterwards. A direct
    /// [`SubstitutionStep::AttributeReferences`] call never runs inside a
    /// build, so this copy diagnoses unconditionally — which is what lets this
    /// step go on being tested in isolation.
    fn record_missing_reference(&self, caps: &Captures<'_>, attr_name: &str) {
        self.parser.record_substitution_warning(
            self.warning_source(caps),
            WarningKind::SkippingReferenceToMissingAttribute {
                name: attr_name.to_string(),
            },
        );
    }

    /// The bytes a **resolved** reference's `value` contributes to the output.
    ///
    /// This is the one thing
    /// [`replace_append`](Replacer::replace_append) writes that did not come
    /// out of the haystack, so it is the one thing that has to be escaped for
    /// a **tokened** haystack to go on holding no reserved codepoint the
    /// tokener did not write. See [`SplicedValueEscaping`].
    fn spliced<'v>(&self, value: &'v str) -> Cow<'v, str> {
        match self.escaping {
            SplicedValueEscaping::Verbatim => Cow::Borrowed(value),

            // A document attribute's value is document text — it never holds
            // a placeholder a tokener wrote — so escaping it is unambiguous,
            // and the consumer's own unescape on the way out hands the
            // document its bytes back.
            SplicedValueEscaping::MaskedPieceBytes => escape_masked_piece_bytes(value),
        }
    }

    /// The source span to attribute a recorded warning to: the offending
    /// reference itself where the haystack is its own source, and the coarse
    /// [`fallback_source`](Self::fallback_source) otherwise.
    fn warning_source(&self, caps: &Captures<'_>) -> Span<'p> {
        if !self.haystack_is_source {
            return self.fallback_source;
        }

        // `unwrap` on group 0 is safe: a capture always has an overall match.
        #[allow(clippy::unwrap_used)]
        let range = caps.get(0).unwrap().range();

        self.fallback_source.slice(range)
    }

    /// Charges `len` bytes of expansion for the reference `caps` matched
    /// against the parse's attribute-expansion budget, and reports whether it
    /// may be expanded. When it may not, the reference's own text has already
    /// been written to `dest`, and the first refusal recorded its warning.
    fn admit(&self, caps: &Captures<'_>, len: usize, dest: &mut String) -> bool {
        match self.parser.charge_attribute_expansion(len) {
            ExpansionCharge::Expand => true,

            ExpansionCharge::Refuse(warning) => {
                dest.push_str(&caps[0]);

                if let Some(warning) = warning {
                    self.parser
                        .record_substitution_warning(self.warning_source(caps), warning);
                }

                false
            }
        }
    }
}

impl Replacer for AttributeReplacer<'_> {
    /// Everything written here comes out of the haystack itself — the escaped
    /// spelling of a reference, the literal `{name}` a missing reference keeps
    /// — except the one thing that does not: the **resolved value** of a
    /// reference that did resolve. Under
    /// [`SplicedValueEscaping::MaskedPieceBytes`] that is the one write that
    /// escapes, which is exactly what a tokened haystack needs and all it
    /// needs: a [`Replacer`] only ever writes replacement text, never touching
    /// the bytes around a match, so the tokener's own already-escaped copy is
    /// left alone and nothing is escaped twice.
    fn replace_append(&mut self, caps: &Captures<'_>, dest: &mut String) {
        // A backslash immediately before the opening brace (`\{name}`) or
        // before the closing brace (`{name\}`) — or both, as in
        // `\{name\}` — escapes the reference: it is emitted literally
        // with the escaping backslash(es) removed and left unexpanded,
        // whether or not the attribute is set. An escaped reference is
        // never treated as a missing reference, so it neither drops the
        // line nor warns, and an escaped counter directive
        // does not advance the counter. This mirrors Asciidoctor, whose
        // `sub_attributes` returns `{#{name}}` when either its leading (`$1`)
        // or trailing (`$4`) backslash capture is present, before any
        // counter, missing-attribute, or resolution handling runs.
        if caps.get(1).is_some() || caps.get(5).is_some() {
            dest.push('{');

            // Groups 2 (the `counter`/`counter2` directive) and 3 (its
            // expression) participate together; a plain reference is group 4.
            if let Some(directive) = caps.get(2) {
                dest.push_str(directive.as_str());
                dest.push(':');
                dest.push_str(&caps[3]);
            } else {
                dest.push_str(&caps[4]);
            }

            dest.push('}');
            return;
        }

        // A `counter`/`counter2` directive resolves (and advances) a counter
        // rather than looking up an existing attribute.
        if let Some(directive) = caps.get(2) {
            // Group 3 always participates when group 2 does (same alternation
            // branch). The expression is `name` or `name:seed`.
            let mut parts = caps[3].splitn(2, ':');
            let name = parts.next().unwrap_or_default();
            let seed = parts.next();

            let (value, from_persisted_state) =
                self.parser.counter_reporting_provenance(name, seed);

            // `counter` displays the new value; `counter2` advances silently.
            // A displayed value is charged like any other expansion: a counter
            // advanced from a long attribute value keeps its length, so it
            // amplifies exactly as a plain reference does. Refused, the
            // directive stays literal (the counter has still advanced).
            if directive.as_str() == "counter" && self.admit(caps, value.len(), dest) {
                if from_persisted_state {
                    // Advanced from the counter's own persisted state — a
                    // prior counter value, or a plain document attribute of
                    // the same name — rather than derived from this call's
                    // own `seed`. Persisted state was never escaped for
                    // *this* haystack (it may have entered as an ordinary
                    // document attribute, or from an earlier, unrelated
                    // reference elsewhere in the document), so it needs
                    // exactly the same escape a resolved reference's value
                    // does. See [`Parser::counter_reporting_provenance`].
                    dest.push_str(&self.spliced(&value));
                } else {
                    // Fresh from `seed` (or the `"1"` default): a slice of
                    // this call's own haystack, already escaped where it
                    // came from a tokener and free to hold a genuine
                    // placeholder the tokener wrote between the braces
                    // (`{counter:a++x++}`). Escaping it here would both
                    // double-escape an escape the tokener already wrote and
                    // hide an occurrence the restore walk holds a body for.
                    dest.push_str(&value);
                }
            }
            return;
        }

        // Otherwise this is a plain attribute reference (group 4).
        let attr_name = &caps[4];

        // Resolve the reference case-insensitively: attribute names are stored
        // lower-cased (both an attribute-entry definition and an API-supplied
        // attribute fold their name), so the lookup name is folded the same way
        // here. This mirrors Asciidoctor's `sub_attributes`, which looks up
        // `key = $2.downcase`. The original spelling is still what is emitted
        // literally for a skipped or missing reference below.
        let lookup_name = attribute_lookup_name(attr_name);
        let value = self.parser.attribute_value(&lookup_name);

        // A reference is "missing" for `attribute-missing` purposes both when
        // the attribute was never assigned at all and when it was explicitly
        // unset (a document `:name!:` entry or an API override that unsets
        // it) — both resolve to `InterpretedValue::Unset`. Only a value-less
        // `Set` attribute or a concrete `Value` counts as present.
        if !self.parser.has_attribute(&lookup_name) || matches!(&*value, InterpretedValue::Unset) {
            match self.mode {
                AttributeMissing::Skip => dest.push_str(&caps[0]),
                AttributeMissing::Drop => {
                    // Drop the reference, leaving the rest of the line intact.
                    // Flag that a missing reference was dropped here so the
                    // caller can remove the line if the drop emptied it
                    // (Asciidoctor's `reject_if_empty`).
                    self.missing_on_line = true;
                }
                AttributeMissing::DropLine => {
                    // Mark the line for removal; whatever is written to `dest`
                    // here is discarded with it. Asciidoctor logs an `INFO`
                    // message ("dropping line containing reference to missing
                    // attribute") for each reference that triggers a drop, so
                    // record the matching diagnostic here.
                    self.missing_on_line = true;
                    self.record_missing_reference(caps, attr_name);
                }
                AttributeMissing::Warn => {
                    dest.push_str(&caps[0]);
                    self.record_missing_reference(caps, attr_name);
                }
            }
            return;
        }

        // A value-less `Set` attribute (e.g. `:foo:` with no `=value`)
        // substitutes to an empty string, matching Asciidoctor.
        if let InterpretedValue::Value(value) = &*value {
            // Charged against the parse's attribute-expansion budget; over it,
            // the reference stays literal, as a skipped missing one does.
            if self.admit(caps, value.len(), dest) {
                dest.push_str(&self.spliced(value.as_ref()));
            }
        }
    }
}

/// Whether a line that dropped a missing reference under
/// [`AttributeMissing::Drop`] should be treated as emptied (and therefore
/// removed, per Asciidoctor's `reject_if_empty`).
///
/// A trailing `\r` left from a CRLF terminator is part of the line ending, not
/// content: a line the drop reduced to just `\r` still counts as empty. The
/// block pipeline strips `\r` before content is assembled, but free-standing
/// text (a docinfo file) is split on `\n` with the `\r` intact, so this guard
/// is what makes a CRLF reference-only line drop there.
fn drop_emptied_line(replaced: &str) -> bool {
    replaced.strip_suffix('\r').unwrap_or(replaced).is_empty()
}

/// Runs the attribute-references substitution over `content`, escaping each
/// value it splices as `escaping` says to.
///
/// Reached through [`SubstitutionStep::AttributeReferences`] — always
/// [`SplicedValueEscaping::Verbatim`] — by everything except the one caller
/// that needs otherwise:
/// [`Attrlist::parse_tokened`](crate::attributes::Attrlist), whose haystack is
/// already-tokened macro-bracket text and which calls this directly.
pub(crate) fn apply_attributes(
    content: &mut Content<'_>,
    parser: &Parser,
    escaping: SplicedValueEscaping,
) {
    if !content.rendered.contains('{') {
        return;
    }

    let mode = AttributeMissing::from_parser(parser);
    let source = content.original();

    // Attribute references are replaced line by line so that, in `drop-line`
    // mode, an individual line carrying a missing reference can be removed
    // without disturbing the lines around it. A reference cannot span a line
    // break, so this matches what a single whole-text pass would produce for
    // every other mode.
    let mut out = String::with_capacity(content.rendered.len());
    let mut changed = false;
    let mut wrote_line = false;

    for line in content.rendered.split('\n') {
        if !line.contains('{') {
            if wrote_line {
                out.push('\n');
            }
            out.push_str(line);
            wrote_line = true;
            continue;
        }

        let mut replacer = AttributeReplacer::new(parser, mode, source, escaping);

        let replaced = ATTRIBUTE_REFERENCE.replace_all(line, replacer.by_ref());

        if replacer.missing_on_line
            && (mode == AttributeMissing::DropLine
                || (mode == AttributeMissing::Drop && drop_emptied_line(&replaced)))
        {
            // Drop the entire line, including its line break: unconditionally
            // in `drop-line` mode, or in `drop` mode when the dropped
            // reference was all the line contained (Asciidoctor's
            // `reject_if_empty`).
            changed = true;
            continue;
        }

        if let Cow::Owned(_) = replaced {
            changed = true;
        }

        if wrote_line {
            out.push('\n');
        }
        out.push_str(&replaced);
        wrote_line = true;
    }

    // If nothing was replaced or dropped, leave the (borrowed) rendering as-is
    // rather than paying for the rebuilt string.
    if changed {
        content.rendered = out.into();
    }
}

/// Applies the attribute-references substitution to a block macro target (the
/// portion between the `::` and the `[` of an `image::`, `video::`, or
/// `audio::` macro), honoring the [`attribute-missing`] document attribute.
///
/// Block macro targets are always a single line, so (unlike
/// [`apply_attributes`]) there is no line splitting. Returns `None` when the
/// target references a missing attribute under
/// [`AttributeMissing::DropLine`] — signaling that the entire block should be
/// dropped — and otherwise returns the substituted target.
///
/// [`attribute-missing`]: https://docs.asciidoctor.org/asciidoc/latest/attributes/unresolved-references/#missing
pub(crate) fn substitute_attributes_in_macro_target<'src>(
    target: Span<'src>,
    parser: &Parser,
) -> Option<CowStr<'src>> {
    let text = target.data();

    // Without a reference there is nothing to substitute (and nothing that
    // could trigger a drop), so the borrowed target is returned as-is.
    if !text.contains('{') {
        return Some(text.into());
    }

    let mode = AttributeMissing::from_parser(parser);

    // The haystack is the target's own text, so a match's offsets are source
    // offsets and a warning names the exact reference. A macro *target* is
    // never tokened — it is the source between the `::` and the `[` — so a
    // resolved value is spliced verbatim.
    let mut replacer = AttributeReplacer::new(parser, mode, target, SplicedValueEscaping::Verbatim)
        .over_its_own_source();

    let replaced = ATTRIBUTE_REFERENCE.replace_all(text, replacer.by_ref());

    if replacer.missing_on_line && mode == AttributeMissing::DropLine {
        return None;
    }

    Some(replaced.into())
}

/// Substitutes attribute references in a block anchor's reftext
/// (`[[id,reftext]]`) against the attributes in effect where the anchor
/// appears, returning the resolved text. This mirrors how attribute references
/// in a block ID (`[#install-{platform-id}]`) or a `reftext=` attribute are
/// resolved when the attribute list is parsed, so the reftext is registered in
/// the catalog with its attributes already expanded and a cross reference by
/// that text resolves.
///
/// The borrowed source text is returned unchanged when it holds no attribute
/// reference, avoiding an allocation in the common case.
pub(crate) fn substitute_attributes_in_reftext<'src>(
    reftext: Span<'src>,
    parser: &Parser,
) -> CowStr<'src> {
    if !reftext.data().contains('{') {
        return reftext.data().into();
    }

    let mut content = Content::from_span(reftext);
    apply_attributes(&mut content, parser, SplicedValueEscaping::Verbatim);
    CowStr::from(content.rendered.to_string())
}

/// Applies the substitutions Asciidoctor applies to an **explicit** reference
/// text before a cross reference shows it: special characters, quotes, and
/// character replacements (Asciidoctor's `apply_reftext_subs`, over its
/// `REFTEXT_SUBS`).
///
/// An explicit reference text is a `reftext` attribute or the reftext of a
/// `[[id,reftext]]` block anchor — on a block, on a section, or on the document
/// itself. The reference text of an *inline* anchor is not one of these: it is
/// read out of content its own block has already substituted.
///
/// The result is HTML, as a title used as the reference text already is, so a
/// cross reference can write either into its link text as is. Without this,
/// `[[a,<b>]]` would put a live `<b>` element in every `<<a>>`.
///
/// The value is substituted as it is stored. One set by an attribute entry
/// (the document's `:reftext:`) already had its special characters escaped by
/// the header substitutions; escaping them a second time is harmless, because
/// the replacements step restores a character reference whose `&` was escaped
/// (`&amp;lt;` back to `&lt;`), exactly as it does in Asciidoctor.
///
/// The tree is folded directly rather than through
/// [`SubstitutionGroup::apply`], whose recognition side effects (registering
/// an attributed span's id, say) belong to the content the text is written in,
/// not to this copy of it.
///
/// The warnings these steps record need the same care. The one place they
/// can arise is an attributed quote's attribute list (`[.{role}]#text#`),
/// whose attribute references are expanded as it is parsed, and the warning
/// is recorded at an offset into `text`, which is no position in the document.
/// So none is kept where it was recorded:
///
/// - A missing attribute is discarded. It was already reported, where it was
///   written, when the attribute list, block anchor, or attribute entry holding
///   the reference text had its own attribute references substituted.
/// - Running out of the attribute-expansion budget
///   (`max-attribute-expansion-size`) is reported again at `location`. The
///   budget stays spent, so every later reference in the document stays
///   literal, and this warning is the only report of why. `location` is the
///   source of the element the reference text names: for a block or a section,
///   the span a duplicate ID is reported at; for the document, its header.
///
/// The warning is recorded as a substitution warning, which is right for a
/// reference text substituted as its ID is registered, outside any inline
/// build. Inside one, that channel is discarded as incidental; a caller there
/// uses [`apply_reftext_subs_reporting`] to report it as the build's own
/// diagnostic.
pub(crate) fn apply_reftext_subs(text: &str, location: Span<'_>, parser: &Parser) -> String {
    apply_reftext_subs_reporting(text, parser, |warning| {
        parser.record_substitution_warning(location, warning);
    })
}

/// [`apply_reftext_subs`], handing the expansion-limit warning, if
/// substituting `text` is where the budget runs out, to `report` rather than
/// recording it. Every other warning the substitutions record is discarded, as
/// there.
pub(crate) fn apply_reftext_subs_reporting(
    text: &str,
    parser: &Parser,
    report: impl FnOnce(WarningKind),
) -> String {
    let group = SubstitutionGroup::Custom(vec![
        SubstitutionStep::SpecialCharacters,
        SubstitutionStep::Quotes,
        SubstitutionStep::CharacterReplacements,
    ]);

    let warnings_before_build = parser.substitution_warnings_len();

    let tree = crate::content::inline_builder::build_for_group(
        &group,
        CowStr::from(text),
        Span::new(text),
        parser,
        None,
    );

    let expansion_limit_exceeded = parser
        .drain_substitution_warnings_since(warnings_before_build)
        .into_iter()
        .find(|deferred| {
            matches!(
                deferred.warning,
                WarningKind::MaxAttributeExpansionExceeded { .. }
            )
        });

    if let Some(deferred) = expansion_limit_exceeded {
        report(deferred.warning);
    }

    crate::content::inline_builder::fold_html(&tree, &*parser.renderer, &parser.render_context())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    mod special_characters {
        use crate::{
            content::{Content, apply_special_characters},
            strings::CowStr,
            tests::prelude::*,
        };

        #[test]
        fn empty() {
            let mut content = Content::from_span(crate::Span::default());
            let p = Parser::default();
            apply_special_characters(&mut content, &*p.renderer, &p.render_context());
            assert!(content.is_empty());
            assert_eq!(content.rendered, CowStr::from(""));
        }

        #[test]
        fn basic_non_empty_span() {
            let mut content = Content::from_span(crate::Span::new("blah"));
            let p = Parser::default();
            apply_special_characters(&mut content, &*p.renderer, &p.render_context());
            assert!(!content.is_empty());
            assert_eq!(content.rendered, CowStr::from("blah"));
        }

        #[test]
        fn match_lt_and_gt() {
            let mut content = Content::from_span(crate::Span::new("bl<ah>"));
            let p = Parser::default();
            apply_special_characters(&mut content, &*p.renderer, &p.render_context());
            assert!(!content.is_empty());
            assert_eq!(content.rendered, CowStr::from("bl&lt;ah&gt;".to_string()));
        }

        #[test]
        fn match_amp() {
            let mut content = Content::from_span(crate::Span::new("bl<a&h>"));
            let p = Parser::default();
            apply_special_characters(&mut content, &*p.renderer, &p.render_context());
            assert!(!content.is_empty());
            assert_eq!(
                content.rendered,
                CowStr::from("bl&lt;a&amp;h&gt;".to_string())
            );
        }
    }

    mod quotes {
        use crate::{
            content::{Content, SubstitutionStep},
            strings::CowStr,
            tests::prelude::*,
        };

        #[test]
        fn empty() {
            let mut content = Content::from_span(crate::Span::default());
            let p = Parser::default();
            SubstitutionGroup::Custom(vec![SubstitutionStep::Quotes]).apply(&mut content, &p, None);
            assert!(content.is_empty());
            assert_eq!(content.rendered, CowStr::from(""));
        }

        #[test]
        fn basic_non_empty_span() {
            let mut content = Content::from_span(crate::Span::new("blah"));
            let p = Parser::default();
            SubstitutionGroup::Custom(vec![SubstitutionStep::Quotes]).apply(&mut content, &p, None);
            assert!(!content.is_empty());
            assert_eq!(content.rendered, CowStr::from("blah"));
        }

        #[test]
        fn ignore_lt_and_gt() {
            let mut content = Content::from_span(crate::Span::new("bl<ah>"));
            let p = Parser::default();
            SubstitutionGroup::Custom(vec![SubstitutionStep::Quotes]).apply(&mut content, &p, None);
            assert!(!content.is_empty());
            assert_eq!(content.rendered, CowStr::from("bl<ah>".to_string()));
        }

        #[test]
        fn strong_word() {
            let mut content = Content::from_span(crate::Span::new("One *word* is strong."));
            let p = Parser::default();
            SubstitutionGroup::Custom(vec![SubstitutionStep::Quotes]).apply(&mut content, &p, None);
            assert!(!content.is_empty());
            assert_eq!(
                content.rendered,
                CowStr::from("One <strong>word</strong> is strong.".to_string())
            );
        }

        #[test]
        fn marked_string_with_id() {
            let mut content = Content::from_span(crate::Span::new(r#"[#id]#a few words#"#));
            let p = Parser::default();
            SubstitutionGroup::Custom(vec![SubstitutionStep::Quotes]).apply(&mut content, &p, None);
            assert!(!content.is_empty());
            assert_eq!(
                content.rendered,
                CowStr::from(r#"<span id="id">a few words</span>"#.to_string())
            );
        }

        #[test]
        fn unconstrained_marked_string_with_id_is_registered() {
            // An ID assigned to *unconstrained* quoted text (here, `##...##`)
            // is rendered as the element's `id` and registered in the catalog
            // so the phrase can be the target of a cross reference.
            let doc = Parser::default().parse(r#"[#the_id]##marked text##"#);

            assert_eq!(
                doc.child_blocks()
                    .next()
                    .unwrap()
                    .rendered_content()
                    .unwrap(),
                r#"<span id="the_id">marked text</span>"#
            );

            assert!(doc.catalog().contains_id("the_id"));
        }

        #[test]
        fn multibyte_leading_char_before_constrained_monospace() {
            // The constrained-monospace leading boundary group matches any
            // non-word Unicode scalar, so it can begin with a multi-byte
            // character, which must be kept whole when the span is
            // recognized past it. (`中` is a word character, so no span can
            // open after it at all.) Each expectation is Asciidoctor 2.0.26's
            // own rendering: the first closing backtick is followed by
            // another, so the span closes on the last one.
            for (leading, expected) in [
                ("€", "€<code>code`</code>"),
                ("中", "中`code``"),
                ("🎉", "🎉<code>code`</code>"),
            ] {
                let source = format!("{leading}`code``");
                let mut content = Content::from_span(crate::Span::new(&source));
                let p = Parser::default();

                // Must not panic on the multi-byte leading character.
                SubstitutionGroup::Custom(vec![SubstitutionStep::Quotes]).apply(
                    &mut content,
                    &p,
                    None,
                );

                assert_eq!(content.rendered, CowStr::from(expected.to_string()));
            }
        }

        #[test]
        fn escaped_leading_backtick_before_constrained_monospace() {
            // The first closing backtick is followed by another backtick, so
            // (as with Asciidoctor's look-ahead) the span runs on to the last
            // one, and the whole match is an escaped construct: the backslash
            // is dropped and the rest is kept literally, as Asciidoctor 2.0.26
            // renders it.
            let mut content = Content::from_span(crate::Span::new(r"\`code``"));
            let p = Parser::default();

            SubstitutionGroup::Custom(vec![SubstitutionStep::Quotes]).apply(&mut content, &p, None);

            assert_eq!(content.rendered, CowStr::from("`code``".to_string()));
        }
    }

    mod attribute_references {
        use crate::{
            attributes::element_attribute::SplicedValueEscaping,
            content::{Content, apply_attributes},
            strings::CowStr,
            tests::prelude::*,
        };

        #[test]
        fn empty() {
            let mut content = Content::from_span(crate::Span::default());
            let p = Parser::default();
            apply_attributes(&mut content, &p, SplicedValueEscaping::Verbatim);
            assert!(content.is_empty());
            assert_eq!(content.rendered, CowStr::from(""));
        }

        #[test]
        fn basic_non_empty_span() {
            let mut content = Content::from_span(crate::Span::new("blah"));
            let p = Parser::default();
            apply_attributes(&mut content, &p, SplicedValueEscaping::Verbatim);
            assert!(!content.is_empty());
            assert_eq!(content.rendered, CowStr::from("blah"));
        }

        #[test]
        fn ignore_non_match() {
            let mut content = Content::from_span(crate::Span::new("bl{ah}"));
            let p = Parser::default();
            apply_attributes(&mut content, &p, SplicedValueEscaping::Verbatim);
            assert!(!content.is_empty());
            assert_eq!(content.rendered, CowStr::from("bl{ah}".to_string()));
        }

        #[test]
        fn escaped_reference_to_unset_attribute_drops_backslash() {
            // `ah` is a valid attribute name but is unset. An escaped reference
            // still has its backslash removed and is passed through literally,
            // matching Asciidoctor (see issue #667).
            let mut content = Content::from_span(crate::Span::new("bl\\{ah}"));
            let p = Parser::default();
            apply_attributes(&mut content, &p, SplicedValueEscaping::Verbatim);
            assert!(!content.is_empty());
            assert_eq!(content.rendered, CowStr::from("bl{ah}".to_string()));
        }

        #[test]
        fn replace_sp_match() {
            let mut content = Content::from_span(crate::Span::new("bl{sp}ah"));
            let p = Parser::default();
            apply_attributes(&mut content, &p, SplicedValueEscaping::Verbatim);
            assert!(!content.is_empty());
            assert_eq!(content.rendered, CowStr::from("bl ah".to_string()));
        }

        #[test]
        fn ignore_escaped_sp_match() {
            let mut content = Content::from_span(crate::Span::new("bl\\{sp}ah"));
            let p = Parser::default();
            apply_attributes(&mut content, &p, SplicedValueEscaping::Verbatim);
            assert!(!content.is_empty());
            assert_eq!(content.rendered, CowStr::from("bl{sp}ah".to_string()));
        }

        #[test]
        fn counter_directive_displays_and_advances() {
            let mut content = Content::from_span(crate::Span::new("{counter:n}-{counter:n}"));
            let p = Parser::default();
            apply_attributes(&mut content, &p, SplicedValueEscaping::Verbatim);
            assert_eq!(content.rendered, CowStr::from("1-2".to_string()));
        }

        #[test]
        fn counter2_directive_advances_silently() {
            let mut content = Content::from_span(crate::Span::new("{counter2:n}{counter:n}"));
            let p = Parser::default();
            apply_attributes(&mut content, &p, SplicedValueEscaping::Verbatim);
            assert_eq!(content.rendered, CowStr::from("2".to_string()));
        }

        #[test]
        fn escaped_counter_directive_is_literal_and_does_not_advance() {
            let mut content = Content::from_span(crate::Span::new("\\{counter:n} {counter:n}"));
            let p = Parser::default();
            apply_attributes(&mut content, &p, SplicedValueEscaping::Verbatim);
            assert_eq!(content.rendered, CowStr::from("{counter:n} 1".to_string()));
        }

        #[test]
        fn escaped_reference_with_both_braces_escaped_drops_backslashes() {
            // `\{name\}` escapes the reference the same way `\{name}` does:
            // both backslashes are removed and the reference is
            // left unexpanded, even when the attribute is set. This
            // is the form Asciidoctor produces for `\{group-id\}`.
            let p = Parser::default().with_intrinsic_attribute(
                "group-id",
                "42",
                crate::parser::ModificationContext::Anywhere,
            );

            let mut content = Content::from_span(crate::Span::new("\\{group-id\\}"));
            apply_attributes(&mut content, &p, SplicedValueEscaping::Verbatim);
            assert_eq!(content.rendered, CowStr::from("{group-id}".to_string()));
        }

        #[test]
        fn escaped_reference_with_only_trailing_brace_escaped_drops_backslash() {
            // A backslash before the closing brace alone (`{name\}`) also
            // escapes the reference, matching Asciidoctor's
            // trailing-backslash capture.
            let p = Parser::default().with_intrinsic_attribute(
                "group-id",
                "42",
                crate::parser::ModificationContext::Anywhere,
            );

            let mut content = Content::from_span(crate::Span::new("{group-id\\}"));
            apply_attributes(&mut content, &p, SplicedValueEscaping::Verbatim);
            assert_eq!(content.rendered, CowStr::from("{group-id}".to_string()));
        }

        #[test]
        fn escaped_counter_with_trailing_backslash_is_literal_and_does_not_advance() {
            // A trailing escape backslash on a counter directive
            // (`{counter:n\}`) emits the reference literally
            // (without the backslash) and does not advance the
            // counter, so the following unescaped reference is `1`.
            let mut content = Content::from_span(crate::Span::new("{counter:n\\} {counter:n}"));
            let p = Parser::default();
            apply_attributes(&mut content, &p, SplicedValueEscaping::Verbatim);
            assert_eq!(content.rendered, CowStr::from("{counter:n} 1".to_string()));
        }

        mod attribute_missing {
            #![allow(clippy::indexing_slicing)]

            use crate::{
                Span,
                attributes::element_attribute::SplicedValueEscaping,
                content::{Content, SubstitutionGroup, apply_attributes},
                parser::ModificationContext,
                tests::prelude::*,
                warnings::WarningKind,
            };

            fn parser_with_mode(mode: &str) -> Parser {
                Parser::default().with_intrinsic_attribute(
                    "attribute-missing",
                    mode,
                    ModificationContext::Anywhere,
                )
            }

            fn render(text: &str, parser: &Parser) -> String {
                let mut content = Content::from_span(crate::Span::new(text));
                apply_attributes(&mut content, parser, SplicedValueEscaping::Verbatim);
                content.rendered.to_string()
            }

            /// Asserts that `warning`'s recorded offset/length select exactly
            /// `expected` out of `text`, i.e. the warning points at that
            /// precise reference in the original source.
            fn assert_spans(warning: &crate::parser::DeferredWarning, text: &str, expected: &str) {
                assert_eq!(
                    &text[warning.offset..warning.offset + warning.len],
                    expected
                );
            }

            #[test]
            fn skip_is_default() {
                let p = Parser::default();
                assert_eq!(render("Hello, {name}!", &p), "Hello, {name}!");
                assert!(p.take_substitution_warnings().is_empty());
            }

            #[test]
            fn skip_explicit() {
                let p = parser_with_mode("skip");
                assert_eq!(render("Hello, {name}!", &p), "Hello, {name}!");
            }

            #[test]
            fn unknown_value_falls_back_to_skip() {
                let p = parser_with_mode("bogus");
                assert_eq!(render("Hello, {name}!", &p), "Hello, {name}!");
            }

            #[test]
            fn drop_removes_only_the_reference() {
                let p = parser_with_mode("drop");
                assert_eq!(render("Hello, {name}!", &p), "Hello, !");
            }

            #[test]
            fn drop_keeps_resolvable_references() {
                let p = parser_with_mode("drop");
                assert_eq!(render("a {sp}b {missing} c", &p), "a  b  c");
            }

            #[test]
            fn drop_removes_line_that_only_contained_the_reference() {
                // A line consisting solely of an unresolved reference is
                // dropped entirely, not left as a blank line (issue #730).
                let p = parser_with_mode("drop");
                assert_eq!(render("Line 1\n{missing}\nLine 2", &p), "Line 1\nLine 2");
            }

            #[test]
            fn drop_keeps_a_line_the_reference_did_not_empty() {
                // The line still has other content after the reference is
                // dropped, so it survives (only the reference is removed).
                let p = parser_with_mode("drop");
                assert_eq!(
                    render("Line 1\ntext {missing}\nLine 2", &p),
                    "Line 1\ntext \nLine 2"
                );
            }

            #[test]
            fn drop_removes_a_leading_or_trailing_reference_only_line() {
                let p = parser_with_mode("drop");
                assert_eq!(render("{missing}\nLine 2", &p), "Line 2");
                assert_eq!(render("Line 1\n{missing}", &p), "Line 1");
            }

            #[test]
            fn drop_can_empty_the_content() {
                // A single line that is only an unresolved reference drops to
                // empty content, mirroring `drop-line`.
                let p = parser_with_mode("drop");
                assert_eq!(render("{missing}", &p), "");
            }

            #[test]
            fn drop_keeps_a_line_emptied_by_a_resolvable_reference() {
                // The line becomes empty, but not because a *missing* reference
                // was dropped, so it is retained.
                let p = parser_with_mode("drop");
                assert_eq!(render("Line 1\n{empty}\nLine 2", &p), "Line 1\n\nLine 2");
            }

            #[test]
            fn drop_line_removes_the_whole_line() {
                let p = parser_with_mode("drop-line");
                assert_eq!(render("Hello, {name}!\nSecond line.", &p), "Second line.");
            }

            #[test]
            fn drop_line_only_drops_lines_with_a_missing_reference() {
                let p = parser_with_mode("drop-line");
                assert_eq!(
                    render("first {sp}line\nsecond {missing} line\nthird line", &p),
                    "first  line\nthird line"
                );
            }

            #[test]
            fn drop_line_can_empty_the_content() {
                let p = parser_with_mode("drop-line");
                assert_eq!(render("{missing}", &p), "");
            }

            #[test]
            fn drop_line_removes_a_line_referencing_an_api_unset_attribute() {
                // An attribute explicitly unset via the API (as opposed to one
                // that was never assigned at all) still counts as "missing" for
                // `attribute-missing` purposes (issue #1117).
                let p = parser_with_mode("drop-line").with_intrinsic_attribute_bool(
                    "version",
                    false,
                    ModificationContext::ApiOnly,
                );
                assert_eq!(render("bootstrap.{version}.min.js", &p), "");
            }

            #[test]
            fn drop_line_records_a_warning_for_the_dropped_reference() {
                // Dropping the line is silent in Asciidoctor's output, but it
                // logs an `INFO` diagnostic naming the missing attribute; the
                // parser records the matching warning.
                let p = parser_with_mode("drop-line");
                assert_eq!(render("Hello, {name}!\nSecond line.", &p), "Second line.");

                let warnings = p.take_substitution_warnings();
                assert_eq!(warnings.len(), 1);
                assert_eq!(
                    warnings[0].warning,
                    WarningKind::SkippingReferenceToMissingAttribute {
                        name: "name".to_string()
                    }
                );
            }

            #[test]
            fn drop_line_records_one_warning_per_missing_reference() {
                // Two missing references on the same dropped line each produce
                // a diagnostic, matching Asciidoctor's
                // per-reference logging.
                let p = parser_with_mode("drop-line");
                assert_eq!(render("a {x} b {y} c\ntail", &p), "tail");
                assert_eq!(p.take_substitution_warnings().len(), 2);
            }

            #[test]
            fn drop_line_does_not_warn_for_a_line_without_a_missing_reference() {
                // Only the line carrying the missing reference is dropped and
                // warned about; a line whose references all resolve is
                // untouched.
                let p = parser_with_mode("drop-line");
                assert_eq!(
                    render("first {sp}line\nsecond {missing} line\nthird line", &p),
                    "first  line\nthird line"
                );

                let warnings = p.take_substitution_warnings();
                assert_eq!(warnings.len(), 1);
                assert_eq!(
                    warnings[0].warning,
                    WarningKind::SkippingReferenceToMissingAttribute {
                        name: "missing".to_string()
                    }
                );
            }

            #[test]
            fn drop_line_points_at_the_precise_reference() {
                // With per-line source spans retained, the drop-line diagnostic
                // names the exact offending reference rather than the whole
                // line.
                let p = parser_with_mode("drop-line");
                let text = "first {alpha} line\nsecond {beta} line";
                let mut content = Content::from_span(Span::new(text));
                SubstitutionGroup::Normal.apply(&mut content, &p, None);

                let warnings = p.take_substitution_warnings();
                assert_eq!(warnings.len(), 2);
                assert_spans(&warnings[0], text, "{alpha}");
                assert_spans(&warnings[1], text, "{beta}");
            }

            #[test]
            fn drop_line_falls_back_to_whole_span_on_a_direct_step_call() {
                // A direct step call substitutes a haystack rendered from
                // somewhere other than its own source, so the drop-line
                // diagnostic names the whole-content span rather than
                // misreporting a location.
                let p = parser_with_mode("drop-line");
                let text = "x {foo} y";
                let mut content = Content::from_span(Span::new(text));
                apply_attributes(&mut content, &p, SplicedValueEscaping::Verbatim);

                let warnings = p.take_substitution_warnings();
                assert_eq!(warnings.len(), 1);
                assert_eq!(warnings[0].offset, 0);
                assert_eq!(warnings[0].len, text.len());
            }

            #[test]
            fn warn_leaves_the_reference_and_records_a_warning() {
                let p = parser_with_mode("warn");
                assert_eq!(render("Hello, {name}!", &p), "Hello, {name}!");

                let warnings = p.take_substitution_warnings();
                assert_eq!(warnings.len(), 1);
                assert_eq!(
                    warnings[0].warning,
                    WarningKind::SkippingReferenceToMissingAttribute {
                        name: "name".to_string()
                    }
                );
            }

            #[test]
            fn warn_records_one_warning_per_missing_reference() {
                let p = parser_with_mode("warn");
                assert_eq!(render("a {x} b {y} c", &p), "a {x} b {y} c");
                assert_eq!(p.take_substitution_warnings().len(), 2);
            }

            #[test]
            fn escaped_missing_reference_drops_the_backslash_and_never_drops_the_line() {
                // An escaped reference has its backslash removed and is passed
                // through literally; it is never treated as a missing
                // reference, so even under `drop-line` the line
                // survives and no warning is recorded.
                let p = parser_with_mode("drop-line");
                assert_eq!(
                    render("In the path /items/\\{id}, x.", &p),
                    "In the path /items/{id}, x."
                );
                assert!(p.take_substitution_warnings().is_empty());
            }

            // The tests below drive `SubstitutionGroup::Normal` — the
            // production seam — so the precise per-reference `warn` location
            // is exercised where it is actually produced: the
            // single-pass builder recognizes each reference against `'src` and
            // records its own node span. The `render`-based tests above call
            // `apply_attributes` directly, which has no source mapping to
            // recover and so names the whole-content span.

            #[test]
            fn warn_points_at_the_precise_reference() {
                let p = parser_with_mode("warn");
                let text = "Hello, {name}!";
                let mut content = Content::from_span(Span::new(text));
                SubstitutionGroup::Normal.apply(&mut content, &p, None);

                let warnings = p.take_substitution_warnings();
                assert_eq!(warnings.len(), 1);
                assert_spans(&warnings[0], text, "{name}");
            }

            #[test]
            fn warn_locates_multiple_references_on_one_line() {
                let p = parser_with_mode("warn");
                let text = "a {x} b {y} c";
                let mut content = Content::from_span(Span::new(text));
                SubstitutionGroup::Normal.apply(&mut content, &p, None);

                let warnings = p.take_substitution_warnings();
                assert_eq!(warnings.len(), 2);
                assert_spans(&warnings[0], text, "{x}");
                assert_spans(&warnings[1], text, "{y}");

                // The two references must resolve to distinct offsets.
                assert_ne!(warnings[0].offset, warnings[1].offset);
            }

            #[test]
            fn warn_locates_references_across_multiple_lines() {
                // The acceptance case for precise per-reference warning
                // locations: several distinct references on different lines
                // of one block, each pointed at individually rather than at
                // the shared whole-block span.
                let p = parser_with_mode("warn");
                let text = "first {alpha} line\nsecond {beta} line\nthird {gamma} line";
                let mut content = Content::from_span(Span::new(text));
                SubstitutionGroup::Normal.apply(&mut content, &p, None);

                let warnings = p.take_substitution_warnings();
                assert_eq!(warnings.len(), 3);
                assert_spans(&warnings[0], text, "{alpha}");
                assert_spans(&warnings[1], text, "{beta}");
                assert_spans(&warnings[2], text, "{gamma}");
            }

            #[test]
            fn warn_distinguishes_repeated_reference_occurrences() {
                let p = parser_with_mode("warn");
                let text = "{dup} and again {dup}";
                let mut content = Content::from_span(Span::new(text));
                SubstitutionGroup::Normal.apply(&mut content, &p, None);

                let warnings = p.take_substitution_warnings();
                assert_eq!(warnings.len(), 2);
                assert_spans(&warnings[0], text, "{dup}");
                assert_spans(&warnings[1], text, "{dup}");

                // Same text, but the two occurrences are at different offsets.
                assert_eq!(warnings[0].offset, 0);
                assert_eq!(warnings[1].offset, text.rfind("{dup}").unwrap());
            }

            #[test]
            fn warn_span_survives_earlier_special_character_expansion() {
                // The key regression guard: special characters run before the
                // attributes step and lengthen the rendered text (`<` ->
                // `&lt;`), so a naive rendered-offset would be
                // wrong. The warning must still name the
                // reference's *original* source offset.
                let p = parser_with_mode("warn");
                let text = "a < b {foo} c";
                let mut content = Content::from_span(Span::new(text));
                SubstitutionGroup::Normal.apply(&mut content, &p, None);

                // Sanity check that the earlier step really did shift offsets.
                assert!(content.rendered().contains("&lt;"));

                let warnings = p.take_substitution_warnings();
                assert_eq!(warnings.len(), 1);
                assert_spans(&warnings[0], text, "{foo}");
                assert_eq!(warnings[0].offset, text.find("{foo}").unwrap());
            }

            #[test]
            fn warn_span_survives_earlier_quote_expansion() {
                // Same guard as above, but for the quotes step, which wraps
                // `*bold*` in markup ahead of the attributes step.
                let p = parser_with_mode("warn");
                let text = "*bold* {foo}";
                let mut content = Content::from_span(Span::new(text));
                SubstitutionGroup::Normal.apply(&mut content, &p, None);

                assert!(content.rendered().contains("<strong>"));

                let warnings = p.take_substitution_warnings();
                assert_eq!(warnings.len(), 1);
                assert_spans(&warnings[0], text, "{foo}");
                assert_eq!(warnings[0].offset, text.find("{foo}").unwrap());
            }

            #[test]
            fn warn_falls_back_to_whole_span_on_a_direct_step_call() {
                // A direct step call has no source mapping to recover, so the
                // warning degrades to the whole-content span rather than
                // misreporting a location.
                let p = parser_with_mode("warn");
                let text = "x {foo} y";
                let mut content = Content::from_span(Span::new(text));
                apply_attributes(&mut content, &p, SplicedValueEscaping::Verbatim);

                let warnings = p.take_substitution_warnings();
                assert_eq!(warnings.len(), 1);
                assert_eq!(warnings[0].offset, 0);
                assert_eq!(warnings[0].len, text.len());
            }
        }
    }

    mod callouts {
        use crate::{
            content::{Content, SubstitutionStep},
            parser::ModificationContext,
            strings::CowStr,
            tests::prelude::*,
        };

        /// Builds a `Content` whose `rendered` text is `text` (as if special
        /// characters had already been substituted), applies the callouts step,
        /// and returns the resulting rendered text.
        fn render_callouts(text: &str, parser: &Parser) -> String {
            let mut content = Content::from_span(crate::Span::new(text));

            // `Content::from` copies the source verbatim into `rendered`, which
            // is exactly the post-special-characters state we want to exercise.
            SubstitutionGroup::Custom(vec![SubstitutionStep::Callouts]).apply(
                &mut content,
                parser,
                None,
            );
            content.rendered.to_string()
        }

        #[test]
        fn empty() {
            let mut content = Content::from_span(crate::Span::default());
            let p = Parser::default();
            SubstitutionGroup::Custom(vec![SubstitutionStep::Callouts]).apply(
                &mut content,
                &p,
                None,
            );
            assert!(content.is_empty());
            assert_eq!(content.rendered, CowStr::from(""));
        }

        #[test]
        fn no_callouts() {
            let p = Parser::default();
            assert_eq!(render_callouts("just some text", &p), "just some text");
        }

        #[test]
        fn lt_without_callout_is_untouched() {
            let p = Parser::default();
            assert_eq!(render_callouts("a &lt;b&gt; c", &p), "a &lt;b&gt; c");
        }

        #[test]
        fn basic_explicit() {
            let p = Parser::default();
            assert_eq!(
                render_callouts("require 'x' &lt;1&gt;", &p),
                r#"require 'x' <b class="conum">(1)</b>"#
            );
        }

        #[test]
        fn line_comment_prefix_preserved() {
            let p = Parser::default();
            assert_eq!(
                render_callouts("puts 'x' # &lt;1&gt;", &p),
                r#"puts 'x' # <b class="conum">(1)</b>"#
            );
        }

        #[test]
        fn multiple_on_one_line() {
            let p = Parser::default();
            assert_eq!(
                render_callouts("puts x &lt;5&gt;&lt;6&gt;", &p),
                r#"puts x <b class="conum">(5)</b><b class="conum">(6)</b>"#
            );
        }

        #[test]
        fn not_at_end_of_line() {
            let p = Parser::default();
            assert_eq!(
                render_callouts("puts \"&lt;1&gt; in the middle\"", &p),
                "puts \"&lt;1&gt; in the middle\""
            );
        }

        #[test]
        fn auto_numbering() {
            let p = Parser::default();
            assert_eq!(
                render_callouts("a &lt;.&gt;\nb &lt;.&gt;\nc &lt;.&gt;", &p),
                "a <b class=\"conum\">(1)</b>\nb <b class=\"conum\">(2)</b>\nc <b class=\"conum\">(3)</b>"
            );
        }

        #[test]
        fn mixed_numbering_ignores_explicit() {
            // Auto-numbering is not aware of explicit numbers.
            let p = Parser::default();
            assert_eq!(
                render_callouts("a &lt;.&gt;\nb &lt;1&gt;\nc &lt;.&gt;", &p),
                "a <b class=\"conum\">(1)</b>\nb <b class=\"conum\">(1)</b>\nc <b class=\"conum\">(2)</b>"
            );
        }

        #[test]
        fn xml_callout() {
            let p = Parser::default();
            assert_eq!(
                render_callouts("&lt;child/&gt; &lt;!--1--&gt;", &p),
                r#"&lt;child/&gt; &lt;!--<b class="conum">(1)</b>--&gt;"#
            );
        }

        #[test]
        fn half_xml_comment_is_not_a_callout() {
            let p = Parser::default();
            assert_eq!(
                render_callouts("First line &lt;1--&gt;", &p),
                "First line &lt;1--&gt;"
            );
        }

        #[test]
        fn escaped_callout() {
            let p = Parser::default();
            assert_eq!(
                render_callouts("require 'x' # \\&lt;1&gt;", &p),
                "require 'x' # &lt;1&gt;"
            );
        }

        #[test]
        fn icons_font() {
            let p = Parser::default().with_intrinsic_attribute(
                "icons",
                "font",
                ModificationContext::Anywhere,
            );
            assert_eq!(
                render_callouts("puts x # &lt;1&gt;", &p),
                r#"puts x <i class="conum" data-value="1"></i><b>(1)</b>"#
            );
        }

        #[test]
        fn icons_image() {
            let p = Parser::default().with_intrinsic_attribute(
                "icons",
                "",
                ModificationContext::Anywhere,
            );
            assert_eq!(
                render_callouts("puts x &lt;1&gt;", &p),
                r#"puts x <img src="./images/icons/callouts/1.png" alt="1">"#
            );
        }

        #[test]
        fn custom_line_comment_prefix() {
            // `line-comment=%` (Erlang). Only `%` is recognized as a prefix.
            let mut content = Content::from_span(crate::Span::new("hello() -> % &lt;1&gt;"));
            let attrlist = crate::attributes::Attrlist::parse(
                crate::Span::new("source,erlang,line-comment=%"),
                &Parser::default(),
                crate::attributes::AttrlistContext::Block,
            )
            .item
            .item;
            let p = Parser::default();
            SubstitutionGroup::Custom(vec![SubstitutionStep::Callouts]).apply(
                &mut content,
                &p,
                Some(&attrlist),
            );
            assert_eq!(
                content.rendered.to_string(),
                r#"hello() -> % <b class="conum">(1)</b>"#
            );
        }

        #[test]
        fn disabled_line_comment_preserves_leading_chars() {
            // `line-comment=` (empty) disables prefix recognition, so the `--`
            // before the callout is preserved verbatim.
            let mut content = Content::from_span(crate::Span::new("-- &lt;1&gt;"));
            let attrlist = crate::attributes::Attrlist::parse(
                crate::Span::new("source,asciidoc,line-comment="),
                &Parser::default(),
                crate::attributes::AttrlistContext::Block,
            )
            .item
            .item;
            let p = Parser::default();
            SubstitutionGroup::Custom(vec![SubstitutionStep::Callouts]).apply(
                &mut content,
                &p,
                Some(&attrlist),
            );
            assert_eq!(
                content.rendered.to_string(),
                r#"-- <b class="conum">(1)</b>"#
            );
        }

        #[test]
        fn document_line_comment_attribute() {
            // The `line-comment` attribute can be set at the document level
            // (here, with no block attrlist), and is honored as a fallback.
            let p = Parser::default().with_intrinsic_attribute(
                "line-comment",
                "%",
                ModificationContext::Anywhere,
            );
            assert_eq!(
                render_callouts("hello() -> % &lt;1&gt;", &p),
                r#"hello() -> % <b class="conum">(1)</b>"#
            );
        }
    }

    mod reftext_subs {
        use crate::{Span, content::apply_reftext_subs, tests::prelude::*};

        // Each expected value below is the link text Asciidoctor 2.0.26 gives
        // a cross reference to a block carrying the reference text named in
        // the test, e.g. `[#p1,reftext="…"]` above a paragraph, then `<<p1>>`.

        /// The reference text substitutions, for a test that raises no
        /// warning and so needs no location to report one at.
        fn reftext_subs(text: &str, parser: &Parser) -> String {
            apply_reftext_subs(text, Span::new(""), parser)
        }

        #[test]
        fn plain_text_is_unchanged() {
            assert_eq!(
                reftext_subs("Plain Ref Text", &Parser::default()),
                "Plain Ref Text"
            );
        }

        #[test]
        fn special_characters_quotes_and_replacements_are_applied() {
            let parser = Parser::default();

            assert_eq!(
                reftext_subs("Ref *Text* & <x>", &parser),
                "Ref <strong>Text</strong> &amp; &lt;x&gt;"
            );

            assert_eq!(
                reftext_subs("Ref (C) -- Text... a -> b", &parser),
                "Ref &#169;&#8201;&#8212;&#8201;Text&#8230;&#8203; a &#8594; b"
            );
        }

        #[test]
        fn macros_are_not_applied() {
            // A URL stays text and a macro stays as written; the special
            // characters inside one are still escaped.
            assert_eq!(
                reftext_subs(
                    "See https://example.org and image:a.png[] and kbd:[F1] and pass:[<b>x</b>]",
                    &Parser::default()
                ),
                "See https://example.org and image:a.png[] and kbd:[F1] and pass:[&lt;b&gt;x&lt;/b&gt;]"
            );
        }

        #[test]
        fn passthroughs_are_not_extracted() {
            // Asciidoctor extracts passthroughs only for a group that includes
            // the macros step, so the markers are text here and what they
            // enclose is substituted like the rest.
            assert_eq!(
                reftext_subs(
                    r"A +*lit*+ and `+*mono*+` and +++<b>raw</b>+++ and \*esc* end",
                    &Parser::default()
                ),
                "A +<strong>lit</strong>+ and <code>+<strong>mono</strong>+</code> and +++&lt;b&gt;raw&lt;/b&gt;+++ and *esc* end"
            );
        }

        #[test]
        fn a_value_escaped_by_the_header_substitutions_is_not_escaped_twice() {
            // `:reftext: Ref *Text* & <x>` stores the value on the left: the
            // header substitutions have already escaped its special
            // characters. The replacements step restores each character
            // reference the second escape broke.
            let parser = Parser::default();

            assert_eq!(
                reftext_subs("Ref *Text* &amp; &lt;x&gt;", &parser),
                "Ref <strong>Text</strong> &amp; &lt;x&gt;"
            );

            // `:reftext: A &amp; B &#169; <x> "`q`"`: a character reference
            // the author wrote was escaped once by the header substitutions,
            // and that one escape is what stays.
            assert_eq!(
                reftext_subs(r#"A &amp;amp; B &amp;#169; &lt;x&gt; "`q`""#, &parser),
                "A &amp;amp; B &amp;#169; &lt;x&gt; &#8220;q&#8221;"
            );
        }

        #[test]
        fn discards_a_missing_attribute_warning() {
            // The attribute list of the attributed quote names a missing
            // attribute, which the build that parses it reports under
            // `attribute-missing=warn`. The attribute pass over the reference
            // text reported it already, where it was written.
            let parser = Parser::default().with_intrinsic_attribute(
                "attribute-missing",
                "warn",
                ModificationContext::Anywhere,
            );

            let warnings_before = parser.substitution_warnings_len();

            assert_eq!(
                apply_reftext_subs(
                    "Ref [.{missing}]#styled#",
                    Span::new("[#p1]\nA paragraph."),
                    &parser
                ),
                r#"Ref <span class="{missing}">styled</span>"#
            );

            assert_eq!(parser.substitution_warnings_len(), warnings_before);
        }

        #[test]
        fn keeps_the_warnings_recorded_before_it() {
            // Only what the reference text's own build recorded is discarded.
            let parser = Parser::default().with_intrinsic_attribute(
                "attribute-missing",
                "warn",
                ModificationContext::Anywhere,
            );

            parser.record_substitution_warning(
                Span::new("earlier"),
                WarningKind::SkippingReferenceToMissingAttribute {
                    name: "earlier".to_string(),
                },
            );

            apply_reftext_subs("Ref [.{missing}]#styled#", Span::new(""), &parser);

            assert_eq!(parser.substitution_warnings_len(), 1);
        }

        #[test]
        fn reports_the_expansion_limit_at_the_location_given() {
            // Expanding `{role}` in the attributed quote's attribute list
            // would pass the one-byte limit, so it stays literal. The budget
            // is spent for the rest of the parse, so the refusal is reported
            // once, at the element the reference text belongs to rather than
            // at an offset into the text.
            let mut parser = Parser::default()
                .with_intrinsic_attribute(
                    "max-attribute-expansion-size",
                    "1",
                    ModificationContext::ApiOnly,
                )
                .with_intrinsic_attribute("role", "wide", ModificationContext::Anywhere);

            // A parse resolves the limit; this one spends none of the budget.
            let _ = parser.parse("");

            let source = Span::new("Some text.\n\n[#p1]\nA paragraph.");
            let location = source.slice(12..source.len());

            let warnings_before = parser.substitution_warnings_len();

            assert_eq!(
                apply_reftext_subs("Ref [.{role}]#styled#", location, &parser),
                r#"Ref <span class="{role}">styled</span>"#
            );

            let recorded: Vec<_> = parser
                .drain_substitution_warnings_since(warnings_before)
                .into_iter()
                .map(|deferred| (deferred.offset, deferred.len, deferred.warning))
                .collect();

            assert_eq!(
                recorded,
                [(
                    12,
                    "[#p1]\nA paragraph.".len(),
                    WarningKind::MaxAttributeExpansionExceeded { limit: 1 }
                )]
            );

            assert!(parser.attribute_expansion_exhausted());
        }

        #[test]
        fn registers_nothing() {
            // The id of an attributed span belongs to the content the span is
            // written in. A reference text is a copy shown elsewhere, so the
            // id is rendered but not registered — `<<inner>>` does not resolve
            // in Asciidoctor either.
            let parser = Parser::default();

            assert_eq!(
                reftext_subs("Ref [#inner]#styled#", &parser),
                r#"Ref <span id="inner">styled</span>"#
            );

            assert!(!parser.catalog().contains_id("inner"));
        }
    }
}
