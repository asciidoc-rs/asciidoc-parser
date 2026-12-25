use std::{
    collections::{HashMap, HashSet},
    ops::Range,
};

use crate::{
    HasSpan, Parser, Span,
    attributes::{
        ElementAttribute,
        element_attribute::{
            BlockStyleShorthand, MASKED_PIECE_PLACEHOLDER, ParseShorthand, restore_into,
        },
    },
    content::{Content, apply_attributes},
    internal::{debug::DebugSliceReference, opaque_iter::opaque_slice_iter},
    span::MatchedItem,
    strings::CowStr,
    warnings::{MatchAndWarnings, Warning, WarningKind},
};

opaque_slice_iter! {
    /// An iterator over the [`ElementAttribute`]s in an [`Attrlist`], returned
    /// by [`Attrlist::attributes`].
    pub struct ElementAttributes<'a> yielding ElementAttribute<'a>;
}

/// The source text that’s used to define attributes for an element is referred
/// to as an **attrlist.** An attrlist is always enclosed in a pair of square
/// brackets. This applies for block attributes as well as attributes on a block
/// or inline macro. The processor splits the attrlist into individual attribute
/// entries, determines whether each entry is a positional or named attribute,
/// parses the entry accordingly, and assigns the result as an attribute on the
/// node.
#[derive(Clone, Eq, Hash, PartialEq, Default)]
pub struct Attrlist<'src> {
    attributes: Vec<ElementAttribute<'src>>,
    anchor: Option<CowStr<'src>>,
    source: Span<'src>,

    /// The attrlist text this list was parsed from, kept only when `source`'s
    /// own bytes are *not* that text. There are two such cases, and both are
    /// about the same thing — the bytes the parse actually read:
    ///
    ///   - [`parse`](Self::parse) substituted attribute references into the
    ///     text before splitting it, so what it parsed is the *expanded* text
    ///     and `source` holds the author's `{name}` spelling.
    ///   - [`into_owned`](Self::into_owned) rebuilt the list from a temporary
    ///     and re-tagged it with a coarser source span, so `source` holds
    ///     whatever that span covers rather than the attrlist text at all.
    ///
    /// `None` for every list whose `source.data()` already *is* the text it
    /// was parsed from — the common case.
    ///
    /// Only [`source_text`](Self::source_text) reads it, for
    /// [`quoted_text_fallback_role`](Self::quoted_text_fallback_role) — the one
    /// accessor that reads the attrlist's own text rather than a parsed
    /// attribute.
    source_text: Option<CowStr<'src>>,
}

impl<'src> Attrlist<'src> {
    /// Rebuilds this attribute list with every borrowed string copied into an
    /// owned one and `source` as its new span, so it can outlive the text it
    /// was parsed from.
    ///
    /// [`parse`](Self::parse) reads its `source` span's bytes **as content**,
    /// so an attribute list can only be parsed from a span that actually holds
    /// the attrlist text. A caller that has those bytes only in a temporary
    /// string — the inline AST builder, whose match string carries an escaped
    /// or attribute-expanded value that no `'src` slice reproduces — parses
    /// from a [`Span::new`] over that temporary and calls this to keep the
    /// result, passing the coarser source span the text corresponds to as the
    /// list's own location tag. Every parsed field is a [`CowStr`], so nothing
    /// but the location depends on the original span — with one exception this
    /// method itself handles:
    /// [`quoted_text_fallback_role`](Self::quoted_text_fallback_role) reads the
    /// attrlist's own *text*, which after the re-tag is no longer what `source`
    /// holds (the temporary's escaped or expanded bytes are precisely what no
    /// `'src` slice reproduces). An owned copy of the text this list was parsed
    /// from therefore rides along in
    /// [`source_text`](Self::source_text), so that accessor goes on reading it.
    ///
    /// That copy is taken through [`source_text`](Self::source_text) rather
    /// than off `self.source` directly, so a list whose own
    /// [`parse`](Self::parse) already expanded an attribute reference carries
    /// the *expanded* text forward rather than reinstating the `{name}`
    /// spelling the re-tag is discarding the span for.
    pub(crate) fn into_owned<'dst>(self, source: Span<'dst>) -> Attrlist<'dst> {
        let source_text = CowStr::from(self.source_text().to_string());

        Attrlist {
            attributes: self
                .attributes
                .into_iter()
                .map(ElementAttribute::into_owned)
                .collect(),
            anchor: self.anchor.map(CowStr::into_owned),
            source,
            source_text: Some(source_text),
        }
    }

    /// [`into_owned`](Self::into_owned), first substituting each
    /// [`MASKED_PIECE_PLACEHOLDER`] occurrence in every parsed value — and in
    /// the retained [`source_text`](Self::source_text) — with the next of
    /// `bodies`, in left-to-right document order.
    ///
    /// This is how a caller restores a masked construct that its attribute
    /// list text still holds. The restore has to happen **after** the parse,
    /// not before it: [`Attrlist::parse`] has to see the placeholder still in
    /// place, so the body's own bytes never reach the split that divides the
    /// list into entries, names, and values.
    ///
    /// A single shared cursor, starting at `0`, walks
    /// [`self.attributes`](Self) in the same order [`Attrlist::parse`] found
    /// them in — which is left-to-right document order, the same order a
    /// placeholder's own position in `bodies` was assigned in — so no index
    /// needs to be carried in the placeholder's own bytes. `source_text` is
    /// an independent full copy of the same text and is restored with a
    /// fresh cursor of its own, from `0` again, for the same reason. See
    /// [`ElementAttribute::into_owned_restoring`] for the per-attribute half,
    /// including what it does to the shorthand offsets, and
    /// [`nth_attribute_token_offset`](Self::nth_attribute_token_offset) /
    /// [`named_attribute_token_offset`](Self::named_attribute_token_offset)
    /// for a caller that needs to restore one attribute's value against a
    /// *slice* of a global body/node list instead of the whole list this
    /// method walks.
    pub(crate) fn into_owned_restoring<'dst>(
        self,
        source: Span<'dst>,
        bodies: &[&str],
    ) -> Attrlist<'dst> {
        let source_text = CowStr::from(self.source_text().to_string());
        let mut cursor = 0usize;

        let attributes = self
            .attributes
            .into_iter()
            .map(|attribute| attribute.into_owned_restoring(bodies, &mut cursor))
            .collect();

        Attrlist {
            attributes,
            // The anchor takes the plain conversion rather than a restoring
            // one: each restoring caller parses a macro's bracket capture, and
            // that never sets an anchor.
            anchor: self.anchor.map(CowStr::into_owned),
            source,
            source_text: Some(restore_into(
                source_text,
                bodies,
                &mut 0usize,
                &mut Vec::new(),
            )),
        }
    }

    /// The number of [`MASKED_PIECE_PLACEHOLDER`] occurrences in every
    /// attribute's name and value that come before `self.attributes[index]`,
    /// in this list's own parse order.
    ///
    /// A caller restoring one attribute's own value against a **slice** of a
    /// global body/node list — rather than the whole list
    /// [`into_owned_restoring`](Self::into_owned_restoring) walks — uses this
    /// to find where that attribute's own occurrences begin: the same
    /// position `into_owned_restoring`'s own shared cursor would be at once
    /// it reached this attribute. Counting occurrences needs no restore of
    /// its own — it reads the still-tokened `name`/`value` text directly — so
    /// this works before any restore has run.
    fn token_offset_before(&self, index: usize) -> usize {
        self.attributes
            .get(..index)
            .unwrap_or_default()
            .iter()
            .map(|attr| {
                attr.name()
                    .map_or(0, |name| name.matches(MASKED_PIECE_PLACEHOLDER).count())
                    + attr.value().matches(MASKED_PIECE_PLACEHOLDER).count()
            })
            .sum()
    }

    /// [`nth_attribute`](Self::nth_attribute), plus the offset into a global
    /// body/node list where that attribute's own placeholder occurrences
    /// begin (see [`token_offset_before`](Self::token_offset_before)).
    pub(crate) fn nth_attribute_token_offset(&self, n: usize) -> Option<usize> {
        let index = self
            .attributes
            .iter()
            .position(|attr| attr.positional_index() == Some(n))?;

        Some(self.token_offset_before(index))
    }

    /// [`named_attribute`](Self::named_attribute), plus the offset into a
    /// global body/node list where that attribute's own placeholder
    /// occurrences begin (see
    /// [`token_offset_before`](Self::token_offset_before)).
    pub(crate) fn named_attribute_token_offset(&self, name: &str) -> Option<usize> {
        let index = self
            .attributes
            .iter()
            .rposition(|attr| attr.name() == Some(name))?;

        Some(self.token_offset_before(index))
    }

    /// **IMPORTANT:** This `source` span passed to this function should NOT
    /// include the opening or closing square brackets for the attrlist.
    /// This is because the rules for closing brackets differ when parsing
    /// inline, macro, and block elements.
    ///
    /// Substitutes attribute references in `source` before splitting it, as
    /// Asciidoctor's `parse_attributes … sub_input: true` does for a block
    /// attribute line and a block macro's attribute list. An **inline**
    /// macro's bracket wants [`parse_substituted`](Self::parse_substituted)
    /// instead.
    pub(crate) fn parse(
        source: Span<'src>,
        parser: &Parser,
        attrlist_context: AttrlistContext,
    ) -> MatchAndWarnings<'src, MatchedItem<'src, Self>> {
        Self::parse_impl(source, parser, attrlist_context, true, &mut vec![])
    }

    /// [`parse`](Self::parse) for a block attribute line, which also returns
    /// the (1-based) positions that the line leaves blank: `[quote,,Source]`
    /// leaves position 2 blank. A list with no entries (`[]`) leaves none.
    ///
    /// [`BlockAttributeLines::clear_positions`] needs them. They are not kept
    /// in the list itself because every block and many inline nodes hold one,
    /// and nothing reads them once the lines above a block are merged.
    pub(crate) fn parse_block_line(
        source: Span<'src>,
        parser: &Parser,
    ) -> (MatchAndWarnings<'src, MatchedItem<'src, Self>>, Vec<usize>) {
        let mut blank_positions = vec![];

        let maw = Self::parse_impl(
            source,
            parser,
            AttrlistContext::Block,
            true,
            &mut blank_positions,
        );

        (maw, blank_positions)
    }

    /// [`parse`](Self::parse) over text whose attribute references have
    /// **already been substituted** — or must not be — so this parse does not
    /// run that substitution itself.
    ///
    /// This is the parse every **inline** macro's bracket takes. Asciidoctor
    /// never substitutes attributes in an inline macro's attribute list of its
    /// own (`extract_attributes_from_text` and the image/icon, cross-reference
    /// and index-term macros all split with a bare `AttributeList#parse`); the
    /// content-level attributes step is the only one that expands a reference
    /// there, and it has run before the macros step sees the bracket. So a
    /// second pass here is not only redundant but wrong:
    ///
    /// - an escaped reference (`\{name}`) is unescaped by the first pass and
    ///   would be expanded by the second (`link:x[\{t},role=r]` shows `{t}` in
    ///   Asciidoctor);
    /// - a `subs=` list naming `macros` without `attributes` leaves every
    ///   reference unexpanded on purpose (`[subs=macros]` +
    ///   `link:x[{t},role=r]` shows `{t}`);
    /// - a `{counter:name}` that the first pass left as text would be advanced,
    ///   changing every later value of that counter.
    pub(crate) fn parse_substituted(
        source: Span<'src>,
        parser: &Parser,
        attrlist_context: AttrlistContext,
    ) -> MatchAndWarnings<'src, MatchedItem<'src, Self>> {
        Self::parse_impl(source, parser, attrlist_context, false, &mut vec![])
    }

    fn parse_impl(
        source: Span<'src>,
        parser: &Parser,
        attrlist_context: AttrlistContext,
        substitute_attributes: bool,
        blank_positions: &mut Vec<usize>,
    ) -> MatchAndWarnings<'src, MatchedItem<'src, Self>> {
        let mut attributes: Vec<ElementAttribute> = vec![];
        let mut parse_shorthand_items = attrlist_context != AttrlistContext::Macro;
        let mut warnings: Vec<Warning<'src>> = vec![];

        // Apply attribute value substitutions before parsing attrlist content,
        // unless the caller has already applied them.
        let source_cow = if substitute_attributes && source.contains('{') && source.contains('}') {
            let mut content = Content::from_span(source);
            apply_attributes(&mut content, parser);
            CowStr::from(content.rendered.to_string())
        } else {
            CowStr::from(source.data())
        };

        // Every *parsed* field below comes out of `source_cow`, so an attribute
        // reference in a value is already expanded by the time a caller reads
        // it. `quoted_text_fallback_role` is the one accessor that reads the
        // list's own text instead, and it must see the same expanded bytes —
        // Asciidoctor's `parse_quoted_text_attributes` runs `sub_attributes`
        // over the list and *then* takes the first positional verbatim. So the
        // expanded text is retained whenever the substitution changed anything,
        // and `source.data()` goes on serving the (overwhelmingly common) case
        // where it did not.
        let substituted = source_cow.as_ref() != source.data();

        // A macro's own brackets hold no anchor: `image::a.png[[x]]` has the
        // positional attribute `[x]`.
        if attrlist_context != AttrlistContext::Macro
            && source_cow.starts_with('[')
            && source_cow.ends_with(']')
        {
            let anchor = source_cow[1..source_cow.len() - 1].to_owned();

            return MatchAndWarnings {
                item: MatchedItem {
                    item: Self {
                        attributes,
                        anchor: Some(CowStr::from(anchor)),
                        source,
                        source_text: substituted.then_some(source_cow),
                    },
                    after: source.discard_all(),
                },
                warnings,
            };
        }

        let mut index = 0;

        // 1-based counter over every comma-delimited entry, incremented per
        // entry — named attributes and blank (`nil`) slots included — so that
        // positional attributes are numbered the way Asciidoctor numbers them
        // (see `nth_attribute`).
        let mut entry_number = 0usize;

        let after_index = loop {
            entry_number += 1;

            let (mut attr, new_index, warning_types) = ElementAttribute::parse(
                &source_cow,
                index,
                parser,
                ParseShorthand(parse_shorthand_items),
                attrlist_context,
            );

            // Because we do attribute value substitution early on in parsing,
            // we can't pinpoint the exact location of warnings in
            // an attribute list. For that reason, individual
            // attribute parsing only returns the warning type and we
            // then map it back to the entire attrlist source.
            for warning_type in warning_types {
                warnings.push(Warning::new(source, warning_type));
            }

            // Shorthand items (the `#id`, `.role`, and `%option` entries) are
            // only recognized in the first attribute position. Once the first
            // attribute has been parsed — whether it was positional or named —
            // disable shorthand parsing so that, for example, a `%header`
            // entered after a named `cols` attribute is not mistaken for an
            // option (the processor ignores it).
            parse_shorthand_items = false;

            // This span's offsets are relative to `new_index`. Reaching it with
            // `Span::discard` instead would scan the whole list before it, once
            // for each entry, to find a line and column that nothing here uses.
            let mut after = Span::new(source_cow.get(new_index..).unwrap_or_default());

            // An empty, *unquoted* positional is a blank (`nil`) slot. An
            // explicit empty *quoted* positional (`""` / `''`) carries a value.
            let is_blank =
                attr.name().is_none() && attr.value().is_empty() && !attr.value_is_quoted();

            // A completely empty (or whitespace-only) attribute list has no
            // entries, so it has no blank one either.
            if is_blank && (entry_number > 1 || !after.is_empty()) {
                blank_positions.push(entry_number);
            }

            // Nothing but blank entries, with nothing after this one. Yield no
            // attributes.
            if is_blank && after.is_empty() && attributes.is_empty() {
                break index;
            }

            if attr.name().is_some() {
                // Asciidoctor skips a named attribute whose value is the
                // unquoted literal `None`: it still consumes a position but is
                // not stored, so an earlier value of the same name stands. A
                // quoted `"None"` is an ordinary value.
                if attr.value_is_quoted() || attr.value() != "None" {
                    attributes.push(attr);
                }
            } else if !is_blank {
                // A positional attribute — including an explicit empty quoted
                // value (`""` / `''`). Record its position so later positionals
                // stay aligned across named and blank entries.
                attr.set_positional_index(entry_number);
                attributes.push(attr);
            }

            // Otherwise this is a blank slot. It consumes `entry_number`
            // (already incremented) but is not stored as an attribute, so a
            // later positional keeps its Asciidoctor position.

            after = after.take_whitespace().after;

            match after.take_prefix(",") {
                Some(comma) => {
                    after = comma.after.take_whitespace().after;

                    if after.starts_with(',') {
                        // Consume the blank slot between consecutive commas
                        // here, advancing the position counter past it. As in
                        // Asciidoctor, this is not reported: a blank slot is
                        // how an author reaches a later positional attribute
                        // (`[quote,,Title of the work]`).
                        entry_number += 1;
                        blank_positions.push(entry_number);
                        after = after.discard(1);
                        index = new_index + after.byte_offset();
                        continue;
                    }

                    index = new_index + after.byte_offset();
                }
                None => {
                    break new_index + after.byte_offset();
                }
            }
        };

        if after_index < source_cow.len() {
            warnings.push(Warning::new(
                source,
                WarningKind::MissingCommaAfterQuotedAttributeValue,
            ));
        }

        MatchAndWarnings {
            item: MatchedItem {
                item: Self {
                    attributes,
                    anchor: None,
                    source,
                    source_text: substituted.then_some(source_cow),
                },
                after: source.discard_all(),
            },
            warnings,
        }
    }

    /// An attribute list with no attributes, located at `source`.
    ///
    /// This is what "the node carried no attribute list" looks like. The
    /// inline nodes that can carry one — [`Image`](crate::inlines::Image),
    /// [`Styled`](crate::inlines::Styled) and [`Ref`](crate::inlines::Ref) —
    /// hold an `Attrlist` outright rather than an `Option<Attrlist>`, so every
    /// consumer reads attributes the same way whether the author wrote a list
    /// or not; the ones written without a list get this. `source` should be a
    /// zero-length slice of the node's own location, so the empty list's
    /// lifetime and position match the node it belongs to.
    #[must_use]
    pub(crate) fn empty(source: Span<'src>) -> Self {
        Self {
            attributes: vec![],
            anchor: None,
            source,
            source_text: None,
        }
    }

    /// Build the attribute list implied by a language-aware fenced code block
    /// (`` ```lang ``).
    ///
    /// A fenced code block whose opening fence carries a language is shorthand
    /// for a source block: it is equivalent to a `[source,<language>]`
    /// attribute list applied to a listing block. The synthesized list
    /// therefore carries the `source` block style in the first position and
    /// the language in the second, so that downstream consumers resolve the
    /// block to a source (highlighted listing) block and can read the
    /// language via [`nth_attribute(2)`](Self::nth_attribute) — without
    /// this parser performing any syntax highlighting itself.
    ///
    /// The language is recorded both as the second positional attribute and as
    /// the named `language` attribute, which is where every source block
    /// records its resolved language.
    ///
    /// The `source` span is set to the language span, since that is the only
    /// portion of the synthesized list that appears in the document source.
    pub(crate) fn source_with_language(language: Span<'src>) -> Self {
        Self {
            attributes: vec![
                ElementAttribute::synthesized_source_style(),
                ElementAttribute::positional_from_span(language),
                ElementAttribute::synthesized_language(CowStr::from(language.data())),
            ],
            anchor: None,
            source: language,

            // A synthesized list has no attrlist text in the document at all
            // (`source` is the language span), and nothing reads this for it.
            source_text: None,
        }
    }

    /// Return this list restyled as a source block's: the first positional
    /// attribute's block style becomes `source` (its ID, role, and option
    /// shorthand items are kept), or a `source` style attribute is inserted
    /// when the list has no first positional attribute.
    pub(crate) fn with_source_style(mut self) -> Self {
        if let Some(first) = self
            .attributes
            .iter_mut()
            .find(|attr| attr.positional_index() == Some(1))
        {
            *first = first.with_block_style("source");
        } else {
            self.attributes
                .insert(0, ElementAttribute::synthesized_source_style());
        }
        self
    }

    /// Return this list with its `language` set to `language`: any named
    /// `language` attribute is replaced by one carrying the new value, as
    /// Asciidoctor assigns `attributes['language']`.
    ///
    /// A named attribute takes precedence over the second positional attribute
    /// when the language is read (see
    /// [`named_or_positional_attribute`](Self::named_or_positional_attribute)),
    /// so the result reads back as `language` either way.
    pub(crate) fn with_language(mut self, language: CowStr<'src>) -> Self {
        self.attributes
            .retain(|attr| attr.name_str() != Some("language"));
        self.attributes
            .push(ElementAttribute::synthesized_language(language));
        self
    }

    /// Return this list with its `linenums` set to `linenums`: any named
    /// `linenums` attribute is replaced by one carrying the new value, as
    /// Asciidoctor assigns `attributes['linenums']` (from a source block's
    /// third positional attribute, its `linenums` option, the
    /// `source-linenums-option` document attribute, or a fenced code block's
    /// info string, as in `` ```ruby,numbered ``).
    pub(crate) fn with_linenums(mut self, linenums: CowStr<'src>) -> Self {
        self.attributes
            .retain(|attr| attr.name_str() != Some("linenums"));
        self.attributes
            .push(ElementAttribute::synthesized_named("linenums", linenums));
        self
    }

    /// Return this image or video macro's attribute list with its `width` and
    /// `height` resolved, where they are given both by name and by position (2
    /// and 3).
    ///
    /// Asciidoctor stores a macro's positional value under its name as it
    /// reaches it, so the later of the two entries takes effect. When that is
    /// the positional one, as in `[width=1,200]`, this adds a named attribute
    /// with its value to the end of the list. The width then reads back as
    /// `200` by name, by position, or with
    /// [`named_or_positional_attribute`](Self::named_or_positional_attribute),
    /// so a reader never needs to know which was written last.
    ///
    /// The first position (an image's `alt`, a video's `poster`) needs no such
    /// step: a named entry that competes with it can only come later.
    pub(crate) fn with_resolved_dimensions(mut self) -> Self {
        for (name, position) in [("width", 2), ("height", 3)] {
            let is_named = |attr: &ElementAttribute<'_>| attr.name_str() == Some(name);

            let last = self
                .attributes
                .iter()
                .rfind(|attr| is_named(attr) || attr.positional_index() == Some(position));

            if let Some(last) = last
                && !is_named(last)
                && self.attributes.iter().any(is_named)
            {
                let resolved = last.with_name(name);
                self.attributes.push(resolved);
            }
        }

        self
    }

    /// Returns an iterator over the attributes contained within
    /// this attrlist.
    ///
    /// When a name is repeated within one list, as in `[role=a,role=b]`, every
    /// entry is returned, in the order written. The last one is in effect, and
    /// is the one [`named_attribute`](Self::named_attribute) returns, except
    /// that every `opts` and `options` entry counts (see
    /// [`options`](Self::options)). An entry whose value is an unquoted `None`
    /// is ignored, so it is not returned.
    ///
    /// The entries can be followed by named attributes that the parser worked
    /// out from them, such as the `language` of a source block, or the `width`
    /// of an image or video macro that sets it by position after setting it by
    /// name (see
    /// [`MediaBlock::macro_attrlist`](crate::blocks::MediaBlock::macro_attrlist)).
    pub fn attributes(&self) -> ElementAttributes<'_> {
        ElementAttributes::new(&self.attributes)
    }

    /// Returns the anchor found in this attribute list, if any.
    pub fn anchor(&self) -> Option<&str> {
        self.anchor.as_deref()
    }

    /// Returns the `title=` attribute's value and whether the normal
    /// substitution group has already been applied to it, if the attribute is
    /// present.
    ///
    /// Unlike [`named_attribute`](Self::named_attribute), this borrows for the
    /// duration of the call only, so it can be read from an `Attrlist` that is
    /// about to be moved (as when block metadata derives a block title from a
    /// `title=` attribute before storing the attribute list on the block). The
    /// returned flag (see [`ElementAttribute::value_is_substituted`]) lets the
    /// caller avoid substituting an already-substituted (single-quoted) value a
    /// second time.
    pub(crate) fn title_attribute(&self) -> Option<(&str, bool)> {
        self.attributes
            .iter()
            .rfind(|attr| attr.name_str() == Some("title"))
            .map(|attr| (attr.value_str(), attr.value_is_substituted()))
    }

    /// Returns the attribute with the given name.
    ///
    /// If the name is repeated, the last one is returned, as in Asciidoctor:
    /// for `[role=a,role=b]`, `role` is `b`. The earlier ones can be read with
    /// [`attributes`](Self::attributes).
    ///
    /// To read the options, use [`options`](Self::options) or
    /// [`has_option`](Self::has_option) instead: every `opts` and `options`
    /// entry adds to them, not only the last.
    pub fn named_attribute(&self, name: &str) -> Option<&ElementAttribute<'src>> {
        self.attributes.iter().rfind(|attr| {
            if let Some(attr_name) = attr.name() {
                attr_name == name
            } else {
                false
            }
        })
    }

    /// Returns the given (1-based) positional attribute.
    ///
    /// **IMPORTANT:** Positions are numbered the way Asciidoctor numbers them:
    /// every comma-delimited entry consumes a position, including named entries
    /// and blank (`nil`) slots. A later positional therefore keeps its position
    /// even when an earlier entry is named or left blank (e.g.
    /// `image::x[Alt,,3]` has `Alt` at position 1 and `3` at position 3,
    /// with position 2 empty). A position that is empty, or that is
    /// occupied by a named attribute, yields `None`.
    pub fn nth_attribute(&self, n: usize) -> Option<&ElementAttribute<'src>> {
        if n == 0 {
            None
        } else {
            self.attributes
                .iter()
                .find(|attr| attr.positional_index() == Some(n))
        }
    }

    /// Returns the attribute with the given name or (1-based) index.
    ///
    /// Some block and macro types provide implicit mappings between attribute
    /// names and positions to permit a shorthand syntax.
    ///
    /// This method will search by name first (see
    /// [`named_attribute`](Self::named_attribute)), and fall back to positional
    /// indexing if the name doesn't yield a match.
    pub fn named_or_positional_attribute(
        &self,
        name: &str,
        index: usize,
    ) -> Option<&ElementAttribute<'src>> {
        self.named_attribute(name)
            .or_else(|| self.nth_attribute(index))
    }

    /// Returns the ID attribute (if any).
    ///
    /// You can assign an ID to a block using the shorthand syntax, the longhand
    /// syntax, or a legacy block anchor.
    ///
    /// In the shorthand syntax, you prefix the name with a hash (`#`) in the
    /// first position attribute:
    ///
    /// ```asciidoc
    /// [#goals]
    /// * Goal 1
    /// * Goal 2
    /// ```
    ///
    /// In the longhand syntax, you use a standard named attribute:
    ///
    /// ```asciidoc
    /// [id=goals]
    /// * Goal 1
    /// * Goal 2
    /// ```
    ///
    /// In the legacy block anchor syntax, you surround the name with double
    /// square brackets:
    ///
    /// ```asciidoc
    /// [[goals]]
    /// * Goal 1
    /// * Goal 2
    /// ```
    pub fn id(&self) -> Option<&str> {
        self.anchor().or_else(|| {
            self.nth_attribute(1)
                .and_then(|attr1| attr1.id())
                .or_else(|| self.named_attribute("id").map(|attr| attr.value()))
        })
    }

    /// Returns any role attributes that were found.
    ///
    /// You can assign one or more roles to blocks and most inline elements
    /// using the `role` attribute. The `role` attribute is a [named attribute].
    /// Even though the attribute name is singular, it may contain multiple
    /// (whitespace-separated) roles. Roles may also be defined using a
    /// shorthand (dot-prefixed) syntax.
    ///
    /// A role:
    /// 1. adds additional semantics to an element
    /// 2. can be used to apply additional styling to a group of elements (e.g.,
    ///    via a CSS class selector)
    /// 3. may activate additional behavior if recognized by the converter
    ///
    /// **TIP:** The `role` attribute in AsciiDoc always get mapped to the
    /// `class` attribute in the HTML output. In other words, role names are
    /// synonymous with HTML class names, thus allowing output elements to be
    /// identified and styled in CSS using class selectors (e.g.,
    /// `sidebarblock.role1`).
    ///
    /// [named attribute]: https://docs.asciidoctor.org/asciidoc/latest/attributes/positional-and-named-attributes/#named
    pub fn roles(&self) -> Vec<&str> {
        let mut roles = self
            .nth_attribute(1)
            .map(|attr1| attr1.roles())
            .unwrap_or_default();

        if let Some(role_attr) = self.named_attribute("role") {
            roles.extend(split_role_value(role_attr.value()));
        }

        roles
    }

    /// Returns the roles of a block that this attribute list decorates.
    ///
    /// These are the same roles as [`roles`](Self::roles) returns, but in the
    /// order Asciidoctor gives a block: the roles of a formal `role=` attribute
    /// first, followed by any shorthand roles (`[.a,role=b]` gives `b`, `a`),
    /// since Asciidoctor appends a block attribute line's shorthand roles to
    /// its `role` attribute.
    pub(crate) fn block_roles(&self) -> Vec<&str> {
        let mut roles: Vec<&str> = self
            .named_attribute("role")
            .map(|role_attr| split_role_value(role_attr.value()).collect())
            .unwrap_or_default();

        if let Some(attr1) = self.nth_attribute(1) {
            roles.extend(attr1.roles());
        }

        roles
    }

    /// [`roles`](Self::roles), pairing each role with the offset into a
    /// global body/node list where *its own* placeholder occurrences begin
    /// (see [`token_offset_before`](Self::token_offset_before)) — a role
    /// from the first positional attribute's own shorthand items and one
    /// from a named `role=` attribute are two different attributes in this
    /// list's own parse order, so a caller restoring a role read off a
    /// still-tokened list (e.g. `untranslated_value` in the macros step)
    /// cannot use one starting offset for both.
    ///
    /// Nor can two roles split out of the *same* source attribute
    /// (`role=++a++ ++b++` is one attribute, two space-separated roles, each
    /// with its own placeholder): each role after the first has to skip past
    /// every placeholder occurrence the roles *before* it, in the same
    /// value, already account for — so the offset is a running count, seeded
    /// from the source attribute's own base offset and advanced by each
    /// role's own occurrence count as the split walks left to right, not one
    /// shared starting point per attribute.
    pub(crate) fn roles_with_token_offset(&self) -> Vec<(&str, usize)> {
        let mut roles: Vec<(&str, usize)> = vec![];

        if let Some(base) = self.nth_attribute_token_offset(1)
            && let Some(attr1) = self.nth_attribute(1)
        {
            let mut offset = base;

            for role in attr1.roles() {
                roles.push((role, offset));
                offset += role.matches(MASKED_PIECE_PLACEHOLDER).count();
            }
        }

        if let Some(base) = self.named_attribute_token_offset("role")
            && let Some(role_attr) = self.named_attribute("role")
        {
            let mut offset = base;

            for role in split_role_value(role_attr.value()) {
                roles.push((role, offset));
                offset += role.matches(MASKED_PIECE_PLACEHOLDER).count();
            }
        }

        roles
    }

    /// The attrlist text this list was parsed from.
    ///
    /// For every list parsed straight from the source it describes, that is
    /// its [`source`](Self::span) span's own bytes. For one rebuilt by
    /// [`into_owned`](Self::into_owned) from a temporary — whose `source` is a
    /// coarser *location tag* rather than the text — it is the
    /// owned copy that method kept.
    pub(crate) fn source_text(&self) -> &str {
        match &self.source_text {
            Some(text) => text.as_ref(),
            None => self.source.data(),
        }
    }

    /// Recovers the role from a quote-delimited first positional attribute (for
    /// example `['role']`) in a quoted-text attribute list.
    ///
    /// This mirrors the `else` branch of Asciidoctor's
    /// `parse_quoted_text_attributes`: when the first positional attribute is
    /// not shorthand (it does not begin with `.` or `#`), Asciidoctor treats
    /// the entire first positional — verbatim, quote characters included —
    /// as the role. The shorthand parser used for the general attribute
    /// list instead strips the surrounding quotes and records no role or
    /// block style for such a value, so a quoted role would otherwise be
    /// dropped.
    ///
    /// Returns the verbatim role only when the first positional attribute was
    /// genuinely quote-delimited; otherwise the normal shorthand path already
    /// produced the role, id, and block style, so this returns `None`.
    pub(crate) fn quoted_text_fallback_role(&self) -> Option<&str> {
        if !self.nth_attribute(1)?.value_is_quoted() {
            return None;
        }

        // Asciidoctor's `parse_quoted_text_attributes` considers only the first
        // positional attribute — the source up to the first comma — and uses it
        // verbatim (quote characters included) as the role. The comma split is
        // on the raw source, matching Asciidoctor's `str.slice 0,
        // (str.index ',')`, so a comma *inside* the quotes truncates
        // the role there too (e.g. `['a,b']` yields the role `'a`)
        // rather than being treated as quoted content. A
        // quote-delimited first positional always leaves at least its
        // opening quote here, so the slice is never empty.
        let raw = self.source_text();
        Some(raw.split_once(',').map_or(raw, |(first, _)| first).trim())
    }

    /// Returns the roles this list assigns when it prefixes a quoted-text span
    /// (`[x]#text#`, `[.x]*text*`, `[x]++text++`, …), one role per entry, in
    /// the order an HTML `class` attribute lists them.
    ///
    /// Quoted text reads its attribute list differently from a block, so this
    /// is a superset of [`roles`](Self::roles). The roles come from three
    /// places:
    ///
    /// 1. A bare first positional attribute is a role, not a style: `[x]#y#`
    ///    gives `x`, and `[x y]#y#` gives `x` and `y`.
    /// 2. Then the shorthand (`.role`) and `role=` roles, as
    ///    [`roles`](Self::roles) returns them: `[x.y,role=z]#y#` gives `x`,
    ///    `y`, and `z`.
    /// 3. When neither of those gives a role and the list assigns no
    ///    [`id`](Self::id), a quote-delimited first positional attribute
    ///    becomes the role verbatim, quotes included: `["q"]#y#` gives `"q"`.
    ///
    /// Points 1 and 3 follow Asciidoctor; point 2 is a **deliberate
    /// divergence**. Asciidoctor 2.0.26's `parse_quoted_text_attributes`
    /// reads only the text before the first comma, splits it on `#` and `.`
    /// only when it *starts* with one of them, and otherwise takes the whole
    /// text as the role, so `[role=red]#a#` gets the class `role=red`,
    /// `[x.y]#b#` the class `x.y`, `[id=i]#d#` the class `id=i`,
    /// `[.a,role=b]#c#` only `a`, and `[#i.a%opt]#x#` the class `a%opt`. This
    /// crate parses the list as a full attribute list instead — named
    /// `role=` and `id=` attributes, every shorthand item, and `%option`
    /// shorthand — which is what an author writing those lists means (#1669,
    /// items 3 and 10).
    ///
    /// Entries are split on any HTML whitespace (space, tab, line feed, form
    /// feed, carriage return), as a browser splits the `class` attribute, so
    /// `[x<TAB>y]#y#` gives `x` and `y` too.
    ///
    /// This is what [`Styled::roles`](crate::inlines::Styled::roles) holds,
    /// and what the built-in HTML renderer writes as the span's `class`. A
    /// custom [`InlineRenderer`](crate::parser::InlineRenderer) can read it
    /// straight off the [`Styled`](crate::inlines::Styled) node its
    /// `render_styled` receives; this method answers the same question for a
    /// caller that holds only the attribute list.
    ///
    /// Don't use it on a block's attribute list: there, a bare first
    /// positional attribute is the block's style, not a role.
    pub fn quoted_text_roles(&self) -> Vec<&str> {
        // `split_ascii_whitespace` splits on exactly HTML's whitespace set,
        // which is how a browser reads the rendered `class`.
        self.quoted_text_class_entries(self.id().is_some())
            .into_iter()
            .flat_map(str::split_ascii_whitespace)
            .collect()
    }

    /// The entries of a quoted-text span's `class` attribute, each kept as
    /// written — [`quoted_text_roles`](Self::quoted_text_roles) before it
    /// splits them — so a bare `[x  y]` stays the one entry `x  y`, exactly as
    /// Asciidoctor writes it.
    ///
    /// `has_id` says whether the span has an id, which suppresses the
    /// quote-delimited fallback role. It is a parameter because a span's id
    /// can come from outside the list (the [`Styled`] node's own `id`).
    ///
    /// [`Styled`]: crate::inlines::Styled
    pub(crate) fn quoted_text_class_entries(&self, has_id: bool) -> Vec<&str> {
        let mut roles = self.roles();

        if let Some(block_style) = self.nth_attribute(1).and_then(|attr1| attr1.block_style()) {
            roles.insert(0, block_style);
        }

        // A quote-delimited first positional attribute (e.g. `['role']`)
        // carries no shorthand role or block style, so the derivation above
        // leaves it out. Asciidoctor treats such a value as a verbatim role —
        // quotes included — so recover it here rather than dropping the role.
        if roles.is_empty()
            && !has_id
            && let Some(role) = self.quoted_text_fallback_role()
        {
            roles.push(role);
        }

        roles
    }

    /// Returns any option attributes that were found.
    ///
    /// The `options` attribute (often abbreviated as `opts`) is a versatile
    /// [named attribute] that can be assigned one or more values. It can be
    /// defined globally as document attribute as well as a block attribute on
    /// an individual block.
    ///
    /// There is no strict schema for options. Any options which are not
    /// recognized are ignored.
    ///
    /// You can assign one or more options to a block using the shorthand or
    /// formal syntax for the options attribute.
    ///
    /// # Shorthand options syntax for blocks
    ///
    /// To assign an option to a block, prefix the value with a percent sign
    /// (`%`) in an attribute list. The percent sign implicitly sets the
    /// `options` attribute.
    ///
    /// ## Example 1: Sidebar block with an option assigned using the shorthand dot
    ///
    /// ```asciidoc
    /// [%option]
    /// ****
    /// This is a sidebar with an option assigned to it, named option.
    /// ****
    /// ```
    ///
    /// You can assign multiple options to a block by prefixing each value with
    /// a percent sign (`%`).
    ///
    /// ## Example 2: Sidebar with two options assigned using the shorthand dot
    /// ```asciidoc
    /// [%option1%option2]
    /// ****
    /// This is a sidebar with two options assigned to it, named option1 and option2.
    /// ****
    /// ```
    ///
    /// # Formal options syntax for blocks
    ///
    /// Explicitly set `options` or `opts`, followed by the equals sign (`=`),
    /// and then the value in an attribute list.
    ///
    /// ## Example 3. Sidebar block with an option assigned using the formal syntax
    /// ```asciidoc
    /// [opts=option]
    /// ****
    /// This is a sidebar with an option assigned to it, named option.
    /// ****
    /// ```
    ///
    /// Separate multiple option values with commas (`,`).
    ///
    /// ## Example 4. Sidebar with three options assigned using the formal syntax
    /// ```asciidoc
    /// [opts="option1,option2"]
    /// ****
    /// This is a sidebar with two options assigned to it, option1 and option2.
    /// ****
    /// ```
    ///
    /// If `opts` or `options` is repeated, or both are used, the options of
    /// every one of them are returned: `[opts=option1,opts=option2]` has both
    /// options.
    ///
    /// [named attribute]: https://docs.asciidoctor.org/asciidoc/latest/attributes/positional-and-named-attributes/#named
    pub fn options(&self) -> Vec<&str> {
        let mut options = self
            .nth_attribute(1)
            .map(|attr1| attr1.options())
            .unwrap_or_default();

        for option_attr in self.attributes.iter().filter(|attr| is_options(attr)) {
            options.extend(split_options(option_attr.value()));
        }

        options
    }

    /// Returns `true` if this attribute list has the named option.
    ///
    /// See [`options()`] for a description of option syntax.
    ///
    /// [`options()`]: Self::options
    pub fn has_option(&self, name: &str) -> bool {
        // PERF: Might help to optimize away the construction of the options
        // Vec.
        self.options().contains(&name)
    }

    /// Returns `true` if this attribute list has the named option in an `opts`
    /// or `options` attribute.
    ///
    /// Asciidoctor reads the shorthand (`%name`) only in the attribute list of
    /// a block, so an include directive and an inline macro must use this.
    pub(crate) fn has_formal_option(&self, name: &str) -> bool {
        self.attributes
            .iter()
            .filter(|attr| is_options(attr))
            .any(|attr| split_options(attr.value()).any(|option| option == name))
    }

    /// Return the block style name from shorthand syntax.
    pub fn block_style(&self) -> Option<&str> {
        self.nth_attribute(1).and_then(|a| a.block_style())
    }

    /// Returns the style that this list, placed above a block, records on it:
    /// the [`block_style`](Self::block_style) or, if there is none, the value
    /// of a named `style` attribute.
    ///
    /// A named style is only recorded. It never selects how the block is
    /// parsed, so parsing decisions must use `block_style` alone. Asciidoctor
    /// also overwrites it with a style of its own on many blocks (a delimited
    /// block or an ordered list, for example), so only the blocks that keep it
    /// may use this.
    ///
    /// A first positional attribute with no block style takes the place of a
    /// named style if it is more than shorthand (`[a b,style=x]`).
    pub(crate) fn recorded_style(&self) -> Option<&str> {
        if let Some(first) = self.nth_attribute(1) {
            let value = first.value();

            // Merging attribute lines can leave an empty, unquoted value.
            let is_shorthand = if value.is_empty() {
                !first.value_is_quoted()
            } else {
                value.starts_with(['.', '#', '%'])
            };

            if !is_shorthand {
                return first.block_style();
            }
        }

        self.named_attribute("style").map(|attr| attr.value())
    }
}

impl<'src> HasSpan<'src> for Attrlist<'src> {
    fn span(&self) -> Span<'src> {
        self.source
    }
}

impl std::fmt::Debug for Attrlist<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Attrlist")
            .field("attributes", &DebugSliceReference(&self.attributes))
            .field("anchor", &self.anchor)
            .field("source", &self.source)
            .finish()
    }
}

/// Split an `opts`/`options` attribute value into individual option tokens,
/// matching Asciidoctor: split on commas, trim surrounding whitespace from each
/// token, and drop empty tokens. So `'opt1,,opt2 , opt3'` yields `opt1`,
/// `opt2`, `opt3`.
fn split_options(value: &str) -> impl Iterator<Item = &str> {
    value
        .split(',')
        .map(str::trim)
        .filter(|opt| !opt.is_empty())
}

/// Whether `attr` is a formal `opts` or `options` attribute. Unlike other named
/// attributes, these add to each other rather than the last one taking effect.
fn is_options(attr: &ElementAttribute<'_>) -> bool {
    matches!(attr.name_str(), Some("opts" | "options"))
}

/// Merges the block attribute lines above a block into a single [`Attrlist`].
///
/// A block can be preceded by more than one attribute list line (optionally
/// straddling the block title). Asciidoctor merges every such line into a
/// single set of attributes, where a later line wins on a name (or position)
/// conflict and otherwise accumulates. [`push`](Self::push) folds each later
/// line in using those semantics:
///
/// * **Named attributes** accumulate; a later attribute with the same name
///   replaces the earlier one (in place, preserving order). `opts` and
///   `options` are the exception: every one of them is kept, since each adds to
///   the options. Those of the later lines come last in the merged list.
/// * **Positional attributes** are matched by position. A later positional
///   replaces the earlier one at the same position, and a blank position on a
///   later line clears it ([`clear_positions`](Self::clear_positions)), so
///   `[quote,A]` / `[quote,,C]` leaves position 2 empty. The first positional
///   additionally carries the block style and shorthand items (`#id`, `.role`,
///   `%option`): the block style and ID are taken from the later line if it
///   specifies them, while roles and options accumulate.
/// * **Roles** follow Asciidoctor's running model once a formal `role=` entry
///   is in play: a formal `role=` *replaces* every role accumulated so far,
///   while shorthand `.role` entries *append*. Because a replacing `role=` on
///   one line can sit between shorthand roles on earlier and later lines, the
///   resolved (ordered) role list is folded into the formal `role` attribute
///   and the first positional is left free of role shorthand, so
///   [`Attrlist::roles`] reports the resolved list. When no formal `role=` is
///   involved, shorthand roles simply accumulate as above.
/// * The **anchor** is taken from the later line if it specifies one.
///
/// The merged list's `source` span is left pointing at the first line, since
/// the merged attributes no longer correspond to a single contiguous span.
///
/// The merged first positional and `role` attribute are each encoded as a
/// single value. Encoding them again for every line would make a long run of
/// lines cost quadratic time, so their parts are held apart while lines are
/// pushed and encoded once, by [`finish`](Self::finish).
///
/// For the same reason, the attributes merged so far are found through an
/// [`AttributeIndex`] rather than by searching them again for every line.
pub(crate) struct BlockAttributeLines<'src> {
    attrlist: Attrlist<'src>,

    /// Where each attribute is in `attrlist`. Built when a second line is
    /// merged, since most blocks have only one.
    index: Option<AttributeIndex>,

    /// Where the first positional attribute is in `attrlist`, if there is one,
    /// and what is known about it.
    stored_first_positional: Option<StoredFirstPositional>,

    /// The first positional attribute's shorthand, once a later line has
    /// changed it. While this is set, the first positional attribute in
    /// `attrlist` is a placeholder for it.
    first_positional: Option<BlockStyleShorthand>,

    /// The roles resolved under the running model, while they are folded into
    /// the formal `role` attribute. While this is set, the `role` attribute in
    /// `attrlist` is a placeholder for it.
    folded_roles: Option<FoldedRoles>,

    /// The `opts` and `options` attributes of the later lines. None of them
    /// replaces another, so they are held here rather than in `attrlist`,
    /// where a long run of them would have to be searched for every line.
    later_options: Vec<ElementAttribute<'src>>,
}

/// The first positional attribute as it is stored in the list that
/// [`BlockAttributeLines`] merges into, before a later line changes its
/// shorthand.
///
/// Its shorthand can be very long, so what the merge needs to know about it is
/// kept here rather than read from the shorthand again for every line.
struct StoredFirstPositional {
    /// The attribute's index in the merged list's attributes.
    slot: usize,

    /// The byte range of the block style in the attribute's value.
    block_style: Option<Range<usize>>,

    /// Whether the attribute is known to have no role shorthand.
    has_no_roles: bool,

    /// Whether the attribute is known to have no ID shorthand.
    has_no_id: bool,
}

impl StoredFirstPositional {
    /// Describe `attr`, which is stored in `slot`. Its roles and ID are read
    /// only once a line needs them.
    fn new(attr: &ElementAttribute<'_>, slot: usize) -> Self {
        Self {
            slot,
            block_style: attr.block_style_range(),
            has_no_roles: false,
            has_no_id: false,
        }
    }
}

/// Finds an attribute merged by [`BlockAttributeLines`] by its name or position
/// in constant time. A *slot* is an index into the merged list's attributes.
///
/// Slots stay valid while lines are merged: an attribute is replaced in place
/// or added at the end, and one that is removed keeps its slot until
/// [`BlockAttributeLines::finish`].
#[derive(Default)]
struct AttributeIndex {
    /// The slot of the last attribute with each name, other than `role`.
    named: HashMap<String, usize>,

    /// The slot of the attribute at each (1-based) Asciidoctor position. See
    /// [`Attrlist::nth_attribute`].
    positional: HashMap<usize, usize>,

    /// The slots of the `role` attributes, in order. There can be more than
    /// one only when the first line repeats the name.
    roles: Vec<usize>,

    /// The slots of the `role` and positional attributes that have been
    /// removed.
    removed: HashSet<usize>,
}

impl AttributeIndex {
    /// Index the attributes of the first line.
    fn of(attributes: &[ElementAttribute<'_>]) -> Self {
        let mut index = Self::default();

        for (slot, attr) in attributes.iter().enumerate() {
            index.add(attr, slot);
        }

        index
    }

    /// Record that `attr` is in `slot`, after every slot recorded so far. It
    /// becomes the one that is found by its name, as with
    /// [`Attrlist::named_attribute`].
    fn add(&mut self, attr: &ElementAttribute<'_>, slot: usize) {
        // An attribute without a position always has a name.
        let name = attr.name_str().unwrap_or_default();

        if let Some(position) = attr.positional_index() {
            self.positional.insert(position, slot);
        } else if name == "role" {
            self.roles.push(slot);
        } else {
            self.named.insert(name.to_string(), slot);
        }
    }

    /// Return the slot of the attribute that `attr`, from a later line,
    /// replaces: the one with the same position or name.
    fn slot_of(&self, attr: &ElementAttribute<'_>) -> Option<usize> {
        match attr.positional_index() {
            Some(position) => self.positional.get(&position),
            None => self.named.get(attr.name_str().unwrap_or_default()),
        }
        .copied()
    }
}

/// The resolved role list held by [`BlockAttributeLines`].
struct FoldedRoles {
    /// The resolved roles, which are joined with spaces to form the `role`
    /// attribute's value.
    roles: Vec<String>,

    /// The number of leading entries in `roles` that are already single roles.
    ///
    /// A later line reads the roles back out of the joined value, which splits
    /// an entry that holds a space. The entries after this point have not been
    /// split that way yet.
    split_through: usize,
}

impl<'src> BlockAttributeLines<'src> {
    /// Start merging with the first block attribute line.
    pub(crate) fn new(first: Attrlist<'src>) -> Self {
        let stored_first_positional = first
            .attributes
            .iter()
            .enumerate()
            .find(|(_, attr)| attr.positional_index() == Some(1))
            .map(|(slot, attr)| StoredFirstPositional::new(attr, slot));

        Self {
            attrlist: first,
            index: None,
            stored_first_positional,
            first_positional: None,
            folded_roles: None,
            later_options: vec![],
        }
    }

    /// Return the block style of the lines so far, as
    /// [`Attrlist::block_style`] would report it once they are
    /// [finished](Self::finish).
    pub(crate) fn block_style(&self) -> Option<&str> {
        match &self.first_positional {
            Some(shorthand) => shorthand.block_style(),
            None => {
                let stored = self.stored_first_positional.as_ref()?;
                let range = stored.block_style.clone()?;

                self.attrlist
                    .attributes
                    .get(stored.slot)
                    .and_then(|attr| attr.value_str().get(range))
            }
        }
    }

    /// Return the first positional attribute of the lines so far, if any, and
    /// what is known about it.
    fn first_positional_mut(
        &mut self,
    ) -> Option<(&mut StoredFirstPositional, &mut ElementAttribute<'src>)> {
        let stored = self.stored_first_positional.as_mut()?;

        self.attrlist
            .attributes
            .get_mut(stored.slot)
            .map(|attr| (stored, attr))
    }

    /// Clear the positional attributes at `positions`, the ones that a later
    /// line leaves blank (see [`Attrlist::parse_block_line`]). To be called
    /// before that line is [pushed](Self::push).
    ///
    /// The first position is left alone: it carries the block style and
    /// shorthand, which are merged rather than replaced.
    pub(crate) fn clear_positions(&mut self, positions: &[usize]) {
        let index = self
            .index
            .get_or_insert_with(|| AttributeIndex::of(&self.attrlist.attributes));

        for position in positions.iter().filter(|position| **position != 1) {
            if let Some(slot) = index.positional.remove(position) {
                index.removed.insert(slot);
            }
        }
    }

    /// Merge a subsequent block attribute line into the lines so far.
    pub(crate) fn push(&mut self, later: Attrlist<'src>) {
        let mut index = self
            .index
            .take()
            .unwrap_or_else(|| AttributeIndex::of(&self.attrlist.attributes));

        // Roles only need the running-model treatment once a formal `role=`
        // entry appears (on this line or an earlier, already-folded one).
        // Otherwise shorthand roles accumulate through the ordinary first-
        // positional merge below, unchanged.
        let fold_roles = !index.roles.is_empty() || later.named_attribute("role").is_some();

        let resolved_roles: Option<FoldedRoles> = if fold_roles {
            // A formal `role=` on the later line replaces the running list;
            // otherwise it carries forward. The later line's shorthand roles
            // then append (matching Asciidoctor, where a line's `role=` is set
            // before its shorthand roles are appended).
            let mut resolved = match later.named_attribute("role") {
                Some(attr) => {
                    let roles: Vec<String> =
                        split_role_value(attr.value()).map(str::to_string).collect();

                    FoldedRoles {
                        split_through: roles.len(),
                        roles,
                    }
                }

                None => self.take_current_roles(),
            };

            if let Some(attr) = later.nth_attribute(1) {
                resolved
                    .roles
                    .extend(attr.roles().iter().map(|r| r.to_string()));
            }

            // Strip role shorthand from our own first positional so the formal
            // `role` attribute set below is the only remaining source of roles.
            if let Some(shorthand) = self.first_positional.as_mut() {
                shorthand.clear_roles();
            } else if let Some((stored, existing)) = self.first_positional_mut()
                && !stored.has_no_roles
            {
                *existing = existing.without_shorthand_roles();

                // Removing the roles can move the block style.
                stored.block_style = existing.block_style_range();
                stored.has_no_roles = true;
            }

            Some(resolved)
        } else {
            None
        };

        // A formal `id=` on the later line replaces an ID that an earlier line
        // set with shorthand (`[#seven]` / `[id=eight]` gives `eight`), unless
        // the later line's own shorthand sets one, which wins over its `id=`.
        if later.named_attribute("id").is_some()
            && later.nth_attribute(1).and_then(|attr| attr.id()).is_none()
        {
            if self.first_positional.is_none()
                && let Some((stored, existing)) = self.first_positional_mut()
                && !stored.has_no_id
            {
                if existing.id().is_some() {
                    self.first_positional = Some(BlockStyleShorthand::of(existing));
                } else {
                    stored.has_no_id = true;
                }
            }

            if let Some(shorthand) = self.first_positional.as_mut() {
                shorthand.clear_id();
            }
        }

        let Attrlist {
            attributes: later_attributes,
            anchor: later_anchor,
            source: _,

            // Kept from the first line, like `source` itself: only inline
            // quoted text reads the list's own text, and an inline list is
            // never merged.
            source_text: _,
        } = later;

        if later_anchor.is_some() {
            self.attrlist.anchor = later_anchor;
        }

        for attr in later_attributes {
            // When folding roles, the resolved role list is applied afterward,
            // so skip the later line's formal `role` attribute here (it is
            // accounted for in `resolved_roles`).
            if fold_roles && attr.name_str() == Some("role") {
                continue;
            }

            // An attribute carries a positional index exactly when it is a
            // positional (unnamed) attribute; a named attribute has `None`.
            // Dispatching on the index keeps a positional at its Asciidoctor
            // position — the same 1-based entry count `nth_attribute` uses,
            // which includes named entries and blank slots — so positions stay
            // aligned across lines even when a later line interleaves named
            // attributes before a positional.
            if is_options(&attr) {
                // Every `opts` and `options` attribute adds to the options.
                self.later_options.push(attr);
            } else if attr.positional_index() == Some(1) {
                // The first positional additionally carries the block style and
                // shorthand items (`#id`, `.role`, `%option`), which are
                // merged. While folding roles, its role shorthand is dropped so
                // roles flow solely through the formal `role` attribute.
                if let Some(shorthand) = self.first_positional.as_mut() {
                    shorthand.merge(&attr, !fold_roles);
                } else if let Some((_, existing)) = self.first_positional_mut() {
                    let mut shorthand = BlockStyleShorthand::of(existing);
                    shorthand.merge(&attr, !fold_roles);
                    self.first_positional = Some(shorthand);
                } else {
                    let attr = if fold_roles {
                        attr.without_shorthand_roles()
                    } else {
                        attr
                    };

                    self.stored_first_positional = Some(StoredFirstPositional::new(
                        &attr,
                        self.attrlist.attributes.len(),
                    ));

                    self.attrlist.attributes.push(attr);
                }
            } else if let Some(existing) = index
                .slot_of(&attr)
                .and_then(|slot| self.attrlist.attributes.get_mut(slot))
            {
                // Any other attribute replaces the earlier one of the same name
                // or at the same position, in place. If the earlier line
                // repeats the name, its last one is in effect.
                *existing = attr;
            } else {
                // Otherwise it extends the list.
                index.add(&attr, self.attrlist.attributes.len());
                self.attrlist.attributes.push(attr);
            }
        }

        // Record the resolved roles in the formal `role` attribute. An empty
        // list removes any existing `role` attribute.
        if let Some(resolved) = resolved_roles {
            if resolved.roles.is_empty() {
                // `finish` takes the attributes out of the list.
                index.removed.extend(index.roles.drain(..));
                self.folded_roles = None;
            } else {
                // `finish` fills in the value.
                let placeholder = ElementAttribute::synthesized_role(String::new());

                if let Some(existing) = index
                    .roles
                    .last()
                    .and_then(|slot| self.attrlist.attributes.get_mut(*slot))
                {
                    *existing = placeholder;
                } else {
                    index.add(&placeholder, self.attrlist.attributes.len());
                    self.attrlist.attributes.push(placeholder);
                }

                self.folded_roles = Some(resolved);
            }
        }

        self.index = Some(index);
    }

    /// Take the roles accumulated so far, in resolved order, as a later line
    /// reads them back from the merged attributes.
    ///
    /// Folded roles are read back out of the `role` attribute's joined value,
    /// so an entry that holds a space comes back as separate roles. Only the
    /// entries added since the last read need splitting.
    fn take_current_roles(&mut self) -> FoldedRoles {
        if let Some(FoldedRoles {
            mut roles,
            split_through,
        }) = self.folded_roles.take()
        {
            let unsplit = roles.split_off(split_through);

            roles.extend(
                unsplit
                    .iter()
                    .flat_map(|role| split_role_value(role))
                    .map(str::to_string),
            );

            return FoldedRoles {
                split_through: roles.len(),
                roles,
            };
        }

        // Roles have not been folded yet, so this is the second line: the
        // first line's formal `role` attribute is what started the fold, and
        // its first positional has not been merged with anything. Read the
        // roles as the first line declares them.
        FoldedRoles {
            roles: self
                .attrlist
                .block_roles()
                .iter()
                .map(|r| r.to_string())
                .collect(),
            split_through: 0,
        }
    }

    /// Return the merged attribute list.
    pub(crate) fn finish(mut self) -> Attrlist<'src> {
        if let Some(shorthand) = self.first_positional.take()
            && let Some((_, existing)) = self.first_positional_mut()
        {
            *existing = shorthand.into_attribute(existing.positional_index());
        }

        let Self {
            mut attrlist,
            index,
            folded_roles,
            later_options,
            ..
        } = self;

        // Without an index, there was only one line, so nothing was merged.
        let Some(AttributeIndex { roles, removed, .. }) = index else {
            return attrlist;
        };

        if let Some(folded) = folded_roles
            && let Some(existing) = roles
                .last()
                .and_then(|slot| attrlist.attributes.get_mut(*slot))
        {
            *existing = ElementAttribute::synthesized_role(folded.roles.join(" "));
        }

        if !removed.is_empty() {
            let mut slot = 0;

            attrlist.attributes.retain(|_| {
                let keep = !removed.contains(&slot);
                slot += 1;
                keep
            });
        }

        attrlist.attributes.extend(later_options);

        attrlist
    }
}

/// Split a formal `role` attribute value into its individual role names: split
/// on any run of HTML whitespace (space, tab, line feed, form feed, carriage
/// return) and drop empty tokens. So `'role1  role2'` and `'role1<TAB>role2'`
/// both yield `role1`, `role2`.
///
/// Asciidoctor's `AbstractNode#roles` splits the same value with Ruby's
/// `String#split`, and a browser reads the rendered `class` the same way.
/// `split_ascii_whitespace` is exactly HTML's whitespace set — the one
/// [`Attrlist::quoted_text_roles`] uses too — so a role list read off the
/// parsed node names the classes a browser sees. (Ruby also splits on a
/// vertical tab, which HTML does not; such a value stays one role here, as it
/// stays one class in the browser.)
///
/// This is the single source of truth for how a `role=` value is tokenized,
/// shared by [`Attrlist::roles`] (which borrows the names),
/// [`Attrlist::roles_with_token_offset`] (whose running offsets depend on
/// splitting identically), and the block-attribute merge (which owns them),
/// so they can never diverge.
fn split_role_value(value: &str) -> impl Iterator<Item = &str> {
    value.split_ascii_whitespace()
}

/// Context for attribute list parsing.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum AttrlistContext {
    /// A block attribute line (`[source,ruby]`).
    Block,

    /// The attribute list in front of formatted text (`[.role]#text#`), and
    /// the other inline lists that are not a macro's own brackets.
    Inline,

    /// The bracketed attribute list of an inline or block macro
    /// (`image:a.png[Alt]`, `https://example.org[text,role=x]`,
    /// `xref:id[text,role=x]`, `image::a.png[Alt]`, `toc::[]`). Parsed as
    /// [`Inline`](Self::Inline) is, except that the `#id`, `.role` and
    /// `%option` **shorthand** is not recognized in the first positional
    /// attribute: Asciidoctor parses a macro's attributes with a plain
    /// `AttributeList`, which knows nothing of shorthand, so `.` and `#` in an
    /// alt or link text (`Version 2.0 logo`, `C# logo`, `Issue #42`) stay part
    /// of that text.
    Macro,
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use crate::{attributes::AttrlistContext, tests::prelude::*};

    #[test]
    fn impl_clone() {
        // Silly test to mark the #[derive(...)] line as covered.
        let p = Parser::default();
        let b1 = crate::attributes::Attrlist::parse(
            crate::Span::new("abc"),
            &p,
            AttrlistContext::Inline,
        )
        .unwrap_if_no_warnings();

        let b2 = b1.item.clone();
        assert_eq!(b1.item, b2);
    }

    #[test]
    fn attribute_reference_substitution_shifts_a_placeholder_byte_offset_in_source_text() {
        // `parse` substitutes attribute references before it splits, so in a
        // text holding a `MASKED_PIECE_PLACEHOLDER` the occurrence the parsed
        // entries see is not where it was written: `{name}` expands ahead of
        // it. `parse_substituted` — the parse every tokened (inline macro)
        // bracket takes — runs no such pass, so there the occurrence stays at
        // the byte it was written at.
        use crate::attributes::element_attribute::MASKED_PIECE_PLACEHOLDER;

        let p = Parser::default().with_intrinsic_attribute(
            "name",
            "a-much-longer-value",
            ModificationContext::Anywhere,
        );

        let source = format!("alt={{name}},title={MASKED_PIECE_PLACEHOLDER}");
        let written_offset = source.find(MASKED_PIECE_PLACEHOLDER).unwrap();
        assert_eq!(written_offset, 17);

        let attrlist = crate::attributes::Attrlist::parse(
            crate::Span::new(&source),
            &p,
            AttrlistContext::Inline,
        )
        .unwrap_if_no_warnings()
        .item;

        let split_offset = attrlist
            .source_text()
            .find(MASKED_PIECE_PLACEHOLDER)
            .unwrap();

        assert_eq!(
            split_offset,
            30,
            "the substitution's own extra length must have moved the placeholder: {:?}",
            attrlist.source_text()
        );

        let attrlist = crate::attributes::Attrlist::parse_substituted(
            crate::Span::new(&source),
            &p,
            AttrlistContext::Macro,
        )
        .unwrap_if_no_warnings()
        .item;

        assert_eq!(attrlist.source_text(), source);

        assert_eq!(
            attrlist.named_attribute("alt").map(|attr| attr.value()),
            Some("{name}")
        );
    }

    #[test]
    fn a_restore_copies_an_unpaired_escape_introducer_through() {
        // The restore walk's decode half is **total** over arbitrary input:
        // an escape introducer followed by a byte that is not one of the
        // three tags this crate writes is copied through with the bytes after
        // it, rather than eating one as a tag (see `escaped_literal`), and
        // the genuine placeholder further along still restores.
        //
        // The tokener escapes every byte it copies, and the parse that splits
        // a tokened text substitutes nothing of its own
        // (`Attrlist::parse_substituted`), so the pipeline itself never
        // produces an unpaired introducer.
        // That is exactly why this is pinned here, over a hand-written
        // tokened text, rather than through a document: totality is what lets
        // every consumer run the unescape unconditionally, and it should not
        // quietly stop holding just because nothing upstream exercises it.
        use crate::attributes::element_attribute::{MASKED_PIECE_ESCAPE, MASKED_PIECE_PLACEHOLDER};

        let p = Parser::default();
        let source = format!("alt=p{MASKED_PIECE_ESCAPE}zq,title={MASKED_PIECE_PLACEHOLDER}");

        let attrlist = crate::attributes::Attrlist::parse_substituted(
            crate::Span::new(&source),
            &p,
            AttrlistContext::Macro,
        )
        .unwrap_if_no_warnings()
        .item
        .into_owned_restoring(crate::Span::new("whatever"), &["real"]);

        assert_eq!(
            attrlist.named_attribute("alt").map(|attr| attr.value()),
            Some(format!("p{MASKED_PIECE_ESCAPE}zq").as_str())
        );

        assert_eq!(
            attrlist.named_attribute("title").map(|attr| attr.value()),
            Some("real")
        );
    }

    #[test]
    fn a_restore_copies_an_occurrence_past_the_end_of_bodies_through() {
        // The restore walk fails **closed** when it finds more placeholder
        // occurrences than the caller supplied bodies for: the surplus
        // occurrence is copied through verbatim rather than panicking or
        // taking a later occurrence's body, and every occurrence the caller
        // *did* supply a body for still restores.
        //
        // No caller can produce this — each tokens exactly as many pieces as
        // it supplies bodies for, and since the tokened parse substitutes no
        // attribute references of its own (`Attrlist::parse_substituted`) an
        // expansion cannot add an occurrence behind the tokener's back either,
        // which is what used to reach this arm. It is pinned directly instead,
        // so a caller that someday breaks the count is caught by this contract
        // rather than by a corrupted neighbouring restore.
        use crate::attributes::element_attribute::MASKED_PIECE_PLACEHOLDER;

        let p = Parser::default();
        let source = format!("alt={MASKED_PIECE_PLACEHOLDER},title={MASKED_PIECE_PLACEHOLDER}");

        // Two occurrences, one body.
        let attrlist = crate::attributes::Attrlist::parse_substituted(
            crate::Span::new(&source),
            &p,
            AttrlistContext::Macro,
        )
        .unwrap_if_no_warnings()
        .item
        .into_owned_restoring(crate::Span::new("whatever"), &["real"]);

        assert_eq!(
            attrlist.named_attribute("alt").map(|attr| attr.value()),
            Some("real")
        );

        assert_eq!(
            attrlist.named_attribute("title").map(|attr| attr.value()),
            Some(MASKED_PIECE_PLACEHOLDER)
        );
    }

    #[test]
    fn token_offset_helpers_count_placeholders_before_the_target_attribute() {
        // Two masked pieces (each one `MASKED_PIECE_PLACEHOLDER` occurrence,
        // as `tokened_bracket`/`tokened_text` would leave it before a
        // restore): one inside a named `role=` attribute, first in this
        // list's own parse order, and one inside the third (positional)
        // entry. A caller restoring the third entry's own value against a
        // *slice* of a global body/node list has to start past the role's
        // own occurrence, not at the whole list's first one — this is the
        // scenario the two `_token_offset` accessors exist for.
        use crate::attributes::element_attribute::MASKED_PIECE_PLACEHOLDER;

        let source = format!("role={MASKED_PIECE_PLACEHOLDER},x,{MASKED_PIECE_PLACEHOLDER}");
        let p = Parser::default();
        let attrlist = crate::attributes::Attrlist::parse(
            crate::Span::new(&source),
            &p,
            AttrlistContext::Inline,
        )
        .unwrap_if_no_warnings()
        .item;

        // Nothing precedes `role=` itself.
        assert_eq!(attrlist.named_attribute_token_offset("role"), Some(0));

        // The third entry (positional index 3) is the *third* attribute in
        // vec order (role, then the blank `x`... no, `x` is itself
        // positional index 2) — one placeholder (role's own) precedes it.
        assert_eq!(attrlist.nth_attribute_token_offset(3), Some(1));

        // A name with no matching attribute finds nothing to offset.
        assert_eq!(attrlist.named_attribute_token_offset("nope"), None);
        assert_eq!(attrlist.nth_attribute_token_offset(99), None);
    }

    #[test]
    fn roles_with_token_offset_pairs_each_role_with_its_own_source_attributes_offset() {
        // A role from the first positional's own shorthand items and one
        // from a named `role=` attribute are two different attributes, and
        // `roles()` merges them into one flat list with no way back to
        // either source — which is exactly why a restoring caller
        // (`untranslated_value`) needs the offset alongside each role rather
        // than one shared starting point.
        use crate::attributes::element_attribute::MASKED_PIECE_PLACEHOLDER;

        let source =
            format!("{MASKED_PIECE_PLACEHOLDER}.shorthand,role={MASKED_PIECE_PLACEHOLDER}");
        let p = Parser::default();
        let attrlist = crate::attributes::Attrlist::parse(
            crate::Span::new(&source),
            &p,
            AttrlistContext::Inline,
        )
        .unwrap_if_no_warnings()
        .item;

        let roles = attrlist.roles_with_token_offset();

        assert_eq!(
            roles,
            vec![("shorthand", 0), (MASKED_PIECE_PLACEHOLDER, 1)],
            "the shorthand role's own attribute is first, so nothing precedes it \
             (offset 0); the named `role=` attribute — still unrestored, so its \
             value is the placeholder itself — is the second attribute, past the \
             shorthand's own one placeholder occurrence (offset 1)"
        );
    }

    #[test]
    fn roles_with_token_offset_advances_past_each_earlier_role_in_the_same_attribute() {
        // Two space-separated roles inside the *same* `role=` attribute
        // (`role=++a++ ++b++`), each carrying its own placeholder — a single
        // attribute, not two, so `named_attribute_token_offset` gives both
        // roles the same *base*, and the second role's own offset has to
        // additionally skip past the first role's own one occurrence, not
        // reuse the base as if only one role were there (Greptile
        // https://github.com/asciidoc-rs/asciidoc-parser/pull/1349#discussion_r3890749214).
        use crate::attributes::element_attribute::MASKED_PIECE_PLACEHOLDER;

        let source = format!("role={MASKED_PIECE_PLACEHOLDER} {MASKED_PIECE_PLACEHOLDER}");
        let p = Parser::default();
        let attrlist = crate::attributes::Attrlist::parse(
            crate::Span::new(&source),
            &p,
            AttrlistContext::Inline,
        )
        .unwrap_if_no_warnings()
        .item;

        assert_eq!(
            attrlist.roles_with_token_offset(),
            vec![(MASKED_PIECE_PLACEHOLDER, 0), (MASKED_PIECE_PLACEHOLDER, 1),],
            "the first role's own occurrence is offset 0; the second role's own \
             occurrence must skip past it rather than reusing offset 0"
        );
    }

    #[test]
    fn roles_with_token_offset_splits_a_tab_separated_value_like_roles() {
        // `roles_with_token_offset` must split a `role=` value exactly as
        // `roles` does, tab included (#1496), or its running offsets would
        // pair a placeholder with the wrong role.
        use crate::attributes::element_attribute::MASKED_PIECE_PLACEHOLDER;

        let source = format!("role=\"{MASKED_PIECE_PLACEHOLDER}\t{MASKED_PIECE_PLACEHOLDER}\"");
        let p = Parser::default();
        let attrlist = crate::attributes::Attrlist::parse(
            crate::Span::new(&source),
            &p,
            AttrlistContext::Inline,
        )
        .unwrap_if_no_warnings()
        .item;

        assert_eq!(
            attrlist.roles(),
            vec![MASKED_PIECE_PLACEHOLDER, MASKED_PIECE_PLACEHOLDER]
        );

        assert_eq!(
            attrlist.roles_with_token_offset(),
            vec![(MASKED_PIECE_PLACEHOLDER, 0), (MASKED_PIECE_PLACEHOLDER, 1)]
        );
    }

    #[test]
    fn named_role_value_splits_on_any_html_whitespace() {
        // Tab, line feed, form feed, and carriage return separate roles just
        // as a space does (#1496). A vertical tab is not HTML whitespace —
        // a browser keeps `f\u{b}g` as one class — so it stays one role.
        let p = Parser::default();
        let attrlist = crate::attributes::Attrlist::parse(
            crate::Span::new("role=\"a\tb\nc\u{c}d\re \t f\u{b}g\""),
            &p,
            AttrlistContext::Inline,
        )
        .unwrap_if_no_warnings()
        .item;

        assert_eq!(attrlist.roles(), vec!["a", "b", "c", "d", "e", "f\u{b}g"]);
    }

    #[test]
    fn impl_default() {
        let attrlist = crate::attributes::Attrlist::default();

        assert_eq!(
            attrlist,
            Attrlist {
                attributes: &[],
                anchor: None,
                source: Span {
                    data: "",
                    line: 1,
                    col: 1,
                    offset: 0
                }
            }
        );

        assert!(attrlist.named_attribute("foo").is_none());

        assert!(attrlist.nth_attribute(0).is_none());
        assert!(attrlist.nth_attribute(1).is_none());
        assert!(attrlist.nth_attribute(42).is_none());

        assert!(attrlist.named_or_positional_attribute("foo", 0).is_none());
        assert!(attrlist.named_or_positional_attribute("foo", 1).is_none());
        assert!(attrlist.named_or_positional_attribute("foo", 42).is_none());

        assert!(attrlist.id().is_none());
        assert!(attrlist.roles().is_empty());
        assert!(attrlist.block_style().is_none());

        assert_eq!(
            attrlist.span(),
            Span {
                data: "",
                line: 1,
                col: 1,
                offset: 0,
            }
        );
    }

    #[test]
    fn empty_source() {
        let p = Parser::default();

        let mi =
            crate::attributes::Attrlist::parse(crate::Span::default(), &p, AttrlistContext::Inline)
                .unwrap_if_no_warnings();

        assert_eq!(
            mi.item,
            Attrlist {
                attributes: &[],
                anchor: None,
                source: Span {
                    data: "",
                    line: 1,
                    col: 1,
                    offset: 0
                }
            }
        );

        assert!(mi.item.named_attribute("foo").is_none());

        assert!(mi.item.nth_attribute(0).is_none());
        assert!(mi.item.nth_attribute(1).is_none());
        assert!(mi.item.nth_attribute(42).is_none());

        assert!(mi.item.named_or_positional_attribute("foo", 0).is_none());
        assert!(mi.item.named_or_positional_attribute("foo", 1).is_none());
        assert!(mi.item.named_or_positional_attribute("foo", 42).is_none());

        assert!(mi.item.id().is_none());
        assert!(mi.item.roles().is_empty());
        assert!(mi.item.block_style().is_none());

        assert_eq!(
            mi.item.span(),
            Span {
                data: "",
                line: 1,
                col: 1,
                offset: 0,
            }
        );

        assert_eq!(
            mi.after,
            Span {
                data: "",
                line: 1,
                col: 1,
                offset: 0
            }
        );
    }

    #[test]
    fn empty_positional_attributes() {
        let p = Parser::default();

        let mi = crate::attributes::Attrlist::parse(
            crate::Span::new(",300,400"),
            &p,
            AttrlistContext::Inline,
        )
        .unwrap_if_no_warnings();

        // A leading comma leaves position 1 blank (a `nil` slot, as in
        // Asciidoctor): it consumes the position but stores no attribute, so
        // `300` and `400` remain at positions 2 and 3.
        assert_eq!(
            mi.item,
            Attrlist {
                attributes: &[
                    ElementAttribute {
                        name: None,
                        shorthand_items: &[],
                        value: "300"
                    },
                    ElementAttribute {
                        name: None,
                        shorthand_items: &[],
                        value: "400"
                    }
                ],
                anchor: None,
                source: Span {
                    data: ",300,400",
                    line: 1,
                    col: 1,
                    offset: 0
                }
            }
        );

        assert!(mi.item.named_attribute("foo").is_none());
        assert!(mi.item.nth_attribute(0).is_none());
        assert!(mi.item.named_or_positional_attribute("foo", 0).is_none());

        assert!(mi.item.id().is_none());
        assert!(mi.item.roles().is_empty());
        assert!(mi.item.block_style().is_none());

        // Position 1 is the blank slot: no attribute there.
        assert!(mi.item.nth_attribute(1).is_none());
        assert!(mi.item.named_or_positional_attribute("alt", 1).is_none());

        assert_eq!(
            mi.item.nth_attribute(2).unwrap(),
            ElementAttribute {
                name: None,
                shorthand_items: &[],
                value: "300"
            }
        );

        assert_eq!(
            mi.item.named_or_positional_attribute("width", 2).unwrap(),
            ElementAttribute {
                name: None,
                shorthand_items: &[],
                value: "300"
            }
        );

        assert_eq!(
            mi.item.nth_attribute(3).unwrap(),
            ElementAttribute {
                name: None,
                shorthand_items: &[],
                value: "400"
            }
        );

        assert_eq!(
            mi.item.named_or_positional_attribute("height", 3).unwrap(),
            ElementAttribute {
                name: None,
                shorthand_items: &[],
                value: "400"
            }
        );

        assert!(mi.item.nth_attribute(4).is_none());
        assert!(mi.item.named_or_positional_attribute("height", 4).is_none());
        assert!(mi.item.nth_attribute(42).is_none());

        assert_eq!(
            mi.item.span(),
            Span {
                data: ",300,400",
                line: 1,
                col: 1,
                offset: 0,
            }
        );

        assert_eq!(
            mi.after,
            Span {
                data: "",
                line: 1,
                col: 9,
                offset: 8
            }
        );
    }

    #[test]
    fn only_positional_attributes() {
        let p = Parser::default();

        let mi = crate::attributes::Attrlist::parse(
            crate::Span::new("Sunset,300,400"),
            &p,
            AttrlistContext::Inline,
        )
        .unwrap_if_no_warnings();

        assert_eq!(
            mi.item,
            Attrlist {
                attributes: &[
                    ElementAttribute {
                        name: None,
                        shorthand_items: &["Sunset"],
                        value: "Sunset"
                    },
                    ElementAttribute {
                        name: None,
                        shorthand_items: &[],
                        value: "300"
                    },
                    ElementAttribute {
                        name: None,
                        shorthand_items: &[],
                        value: "400"
                    }
                ],
                anchor: None,
                source: Span {
                    data: "Sunset,300,400",
                    line: 1,
                    col: 1,
                    offset: 0
                }
            }
        );

        assert!(mi.item.named_attribute("foo").is_none());
        assert!(mi.item.nth_attribute(0).is_none());
        assert!(mi.item.named_or_positional_attribute("foo", 0).is_none());

        assert!(mi.item.id().is_none());
        assert!(mi.item.roles().is_empty());
        assert_eq!(mi.item.block_style().unwrap(), "Sunset");

        assert_eq!(
            mi.item.nth_attribute(1).unwrap(),
            ElementAttribute {
                name: None,
                shorthand_items: &["Sunset"],
                value: "Sunset"
            }
        );

        assert_eq!(
            mi.item.named_or_positional_attribute("alt", 1).unwrap(),
            ElementAttribute {
                name: None,
                shorthand_items: &["Sunset"],
                value: "Sunset"
            }
        );

        assert_eq!(
            mi.item.nth_attribute(2).unwrap(),
            ElementAttribute {
                name: None,
                shorthand_items: &[],
                value: "300"
            }
        );

        assert_eq!(
            mi.item.named_or_positional_attribute("width", 2).unwrap(),
            ElementAttribute {
                name: None,
                shorthand_items: &[],
                value: "300"
            }
        );

        assert_eq!(
            mi.item.nth_attribute(3).unwrap(),
            ElementAttribute {
                name: None,
                shorthand_items: &[],
                value: "400"
            }
        );

        assert_eq!(
            mi.item.named_or_positional_attribute("height", 3).unwrap(),
            ElementAttribute {
                name: None,
                shorthand_items: &[],
                value: "400"
            }
        );

        assert!(mi.item.nth_attribute(4).is_none());
        assert!(mi.item.named_or_positional_attribute("height", 4).is_none());
        assert!(mi.item.nth_attribute(42).is_none());

        assert_eq!(
            mi.item.span(),
            Span {
                data: "Sunset,300,400",
                line: 1,
                col: 1,
                offset: 0,
            }
        );

        assert_eq!(
            mi.after,
            Span {
                data: "",
                line: 1,
                col: 15,
                offset: 14
            }
        );
    }

    #[test]
    fn trim_trailing_space() {
        let p = Parser::default();

        let mi = crate::attributes::Attrlist::parse(
            crate::Span::new("Sunset ,300 , 400"),
            &p,
            AttrlistContext::Inline,
        )
        .unwrap_if_no_warnings();

        assert_eq!(
            mi.item,
            Attrlist {
                attributes: &[
                    ElementAttribute {
                        name: None,
                        shorthand_items: &["Sunset"],
                        value: "Sunset"
                    },
                    ElementAttribute {
                        name: None,
                        shorthand_items: &[],
                        value: "300"
                    },
                    ElementAttribute {
                        name: None,
                        shorthand_items: &[],
                        value: "400"
                    }
                ],
                anchor: None,
                source: Span {
                    data: "Sunset ,300 , 400",
                    line: 1,
                    col: 1,
                    offset: 0
                }
            }
        );

        assert!(mi.item.named_attribute("foo").is_none());
        assert!(mi.item.nth_attribute(0).is_none());
        assert!(mi.item.named_or_positional_attribute("foo", 0).is_none());

        assert!(mi.item.id().is_none());
        assert!(mi.item.roles().is_empty());
        assert_eq!(mi.item.block_style().unwrap(), "Sunset");

        assert_eq!(
            mi.item.nth_attribute(1).unwrap(),
            ElementAttribute {
                name: None,
                shorthand_items: &["Sunset"],
                value: "Sunset"
            }
        );

        assert_eq!(
            mi.item.named_or_positional_attribute("alt", 1).unwrap(),
            ElementAttribute {
                name: None,
                shorthand_items: &["Sunset"],
                value: "Sunset"
            }
        );

        assert_eq!(
            mi.item.nth_attribute(2).unwrap(),
            ElementAttribute {
                name: None,
                shorthand_items: &[],
                value: "300"
            }
        );

        assert_eq!(
            mi.item.named_or_positional_attribute("width", 2).unwrap(),
            ElementAttribute {
                name: None,
                shorthand_items: &[],
                value: "300"
            }
        );

        assert_eq!(
            mi.item.nth_attribute(3).unwrap(),
            ElementAttribute {
                name: None,
                shorthand_items: &[],
                value: "400"
            }
        );

        assert_eq!(
            mi.item.named_or_positional_attribute("height", 3).unwrap(),
            ElementAttribute {
                name: None,
                shorthand_items: &[],
                value: "400"
            }
        );

        assert!(mi.item.nth_attribute(4).is_none());
        assert!(mi.item.named_or_positional_attribute("height", 4).is_none());
        assert!(mi.item.nth_attribute(42).is_none());

        assert_eq!(
            mi.item.span(),
            Span {
                data: "Sunset ,300 , 400",
                line: 1,
                col: 1,
                offset: 0,
            }
        );

        assert_eq!(
            mi.after,
            Span {
                data: "",
                line: 1,
                col: 18,
                offset: 17
            }
        );
    }

    #[test]
    fn only_named_attributes() {
        let p = Parser::default();

        let mi = crate::attributes::Attrlist::parse(
            crate::Span::new("alt=Sunset,width=300,height=400"),
            &p,
            AttrlistContext::Inline,
        )
        .unwrap_if_no_warnings();

        assert_eq!(
            mi.item,
            Attrlist {
                attributes: &[
                    ElementAttribute {
                        name: Some("alt"),
                        shorthand_items: &[],
                        value: "Sunset"
                    },
                    ElementAttribute {
                        name: Some("width"),
                        shorthand_items: &[],
                        value: "300"
                    },
                    ElementAttribute {
                        name: Some("height"),
                        shorthand_items: &[],
                        value: "400"
                    }
                ],
                anchor: None,
                source: Span {
                    data: "alt=Sunset,width=300,height=400",
                    line: 1,
                    col: 1,
                    offset: 0
                }
            }
        );

        assert!(mi.item.named_attribute("foo").is_none());
        assert!(mi.item.named_or_positional_attribute("foo", 0).is_none());

        assert_eq!(
            mi.item.named_attribute("alt").unwrap(),
            ElementAttribute {
                name: Some("alt"),
                shorthand_items: &[],
                value: "Sunset"
            }
        );

        assert_eq!(
            mi.item.named_or_positional_attribute("alt", 1).unwrap(),
            ElementAttribute {
                name: Some("alt"),
                shorthand_items: &[],
                value: "Sunset"
            }
        );

        assert_eq!(
            mi.item.named_attribute("width").unwrap(),
            ElementAttribute {
                name: Some("width"),
                shorthand_items: &[],
                value: "300"
            }
        );

        assert_eq!(
            mi.item.named_or_positional_attribute("width", 2).unwrap(),
            ElementAttribute {
                name: Some("width"),
                shorthand_items: &[],
                value: "300"
            }
        );

        assert_eq!(
            mi.item.named_attribute("height").unwrap(),
            ElementAttribute {
                name: Some("height"),
                shorthand_items: &[],
                value: "400"
            }
        );

        assert_eq!(
            mi.item.named_or_positional_attribute("height", 3).unwrap(),
            ElementAttribute {
                name: Some("height"),
                shorthand_items: &[],
                value: "400"
            }
        );

        assert!(mi.item.nth_attribute(0).is_none());
        assert!(mi.item.nth_attribute(1).is_none());
        assert!(mi.item.nth_attribute(2).is_none());
        assert!(mi.item.nth_attribute(3).is_none());
        assert!(mi.item.nth_attribute(4).is_none());
        assert!(mi.item.nth_attribute(42).is_none());

        assert!(mi.item.id().is_none());
        assert!(mi.item.roles().is_empty());
        assert!(mi.item.block_style().is_none());

        assert_eq!(
            mi.item.span(),
            Span {
                data: "alt=Sunset,width=300,height=400",
                line: 1,
                col: 1,
                offset: 0
            }
        );

        assert_eq!(
            mi.after,
            Span {
                data: "",
                line: 1,
                col: 32,
                offset: 31
            }
        );
    }

    #[test]
    fn ignore_named_attribute_with_none_value() {
        let p = Parser::default();
        let mi = crate::attributes::Attrlist::parse(
            crate::Span::new("alt=Sunset,width=None,height=400"),
            &p,
            AttrlistContext::Inline,
        )
        .unwrap_if_no_warnings();

        assert_eq!(
            mi.item,
            Attrlist {
                attributes: &[
                    ElementAttribute {
                        name: Some("alt"),
                        shorthand_items: &[],
                        value: "Sunset"
                    },
                    ElementAttribute {
                        name: Some("height"),
                        shorthand_items: &[],
                        value: "400"
                    }
                ],
                anchor: None,
                source: Span {
                    data: "alt=Sunset,width=None,height=400",
                    line: 1,
                    col: 1,
                    offset: 0
                }
            }
        );

        assert!(mi.item.named_attribute("foo").is_none());
        assert!(mi.item.named_or_positional_attribute("foo", 0).is_none());

        assert_eq!(
            mi.item.named_attribute("alt").unwrap(),
            ElementAttribute {
                name: Some("alt"),
                shorthand_items: &[],
                value: "Sunset"
            }
        );

        assert_eq!(
            mi.item.named_or_positional_attribute("alt", 1).unwrap(),
            ElementAttribute {
                name: Some("alt"),
                shorthand_items: &[],
                value: "Sunset"
            }
        );

        assert!(mi.item.named_attribute("width").is_none());
        assert!(mi.item.named_or_positional_attribute("width", 2).is_none());

        assert_eq!(
            mi.item.named_attribute("height").unwrap(),
            ElementAttribute {
                name: Some("height"),
                shorthand_items: &[],
                value: "400"
            }
        );

        assert_eq!(
            mi.item.named_or_positional_attribute("height", 2).unwrap(),
            ElementAttribute {
                name: Some("height"),
                shorthand_items: &[],
                value: "400"
            }
        );

        assert!(mi.item.nth_attribute(0).is_none());
        assert!(mi.item.nth_attribute(1).is_none());
        assert!(mi.item.nth_attribute(2).is_none());
        assert!(mi.item.nth_attribute(3).is_none());
        assert!(mi.item.nth_attribute(4).is_none());
        assert!(mi.item.nth_attribute(42).is_none());

        assert!(mi.item.id().is_none());
        assert!(mi.item.roles().is_empty());
        assert!(mi.item.block_style().is_none());

        assert_eq!(
            mi.item.span(),
            Span {
                data: "alt=Sunset,width=None,height=400",
                line: 1,
                col: 1,
                offset: 0
            }
        );

        assert_eq!(
            mi.after,
            Span {
                data: "",
                line: 1,
                col: 33,
                offset: 32
            }
        );
    }

    #[test]
    fn err_unparsed_remainder_after_value() {
        let p = Parser::default();

        let maw = crate::attributes::Attrlist::parse(
            crate::Span::new("alt=\"Sunset\"width=300"),
            &p,
            AttrlistContext::Inline,
        );

        let mi = maw.item.clone();

        assert_eq!(
            mi.item,
            Attrlist {
                attributes: &[ElementAttribute {
                    name: Some("alt"),
                    shorthand_items: &[],
                    value: "Sunset"
                }],
                anchor: None,
                source: Span {
                    data: "alt=\"Sunset\"width=300",
                    line: 1,
                    col: 1,
                    offset: 0
                }
            }
        );

        assert_eq!(
            mi.after,
            Span {
                data: "",
                line: 1,
                col: 22,
                offset: 21
            }
        );

        assert_eq!(
            maw.warnings,
            vec![Warning {
                location: Span {
                    data: "alt=\"Sunset\"width=300",
                    line: 1,
                    col: 1,
                    offset: 0,
                },
                kind: WarningKind::MissingCommaAfterQuotedAttributeValue,
            }]
        );
    }

    #[test]
    fn propagates_error_from_element_attribute() {
        let p = Parser::default();

        let maw = crate::attributes::Attrlist::parse(
            crate::Span::new("foo%#id"),
            &p,
            AttrlistContext::Inline,
        );

        let mi = maw.item.clone();

        assert_eq!(
            mi.item,
            Attrlist {
                attributes: &[ElementAttribute {
                    name: None,
                    shorthand_items: &["foo", "#id"],
                    value: "foo%#id"
                }],
                anchor: None,
                source: Span {
                    data: "foo%#id",
                    line: 1,
                    col: 1,
                    offset: 0
                }
            }
        );

        assert_eq!(
            mi.after,
            Span {
                data: "",
                line: 1,
                col: 8,
                offset: 7
            }
        );

        assert_eq!(
            maw.warnings,
            vec![Warning {
                location: Span {
                    data: "foo%#id",
                    line: 1,
                    col: 1,
                    offset: 0,
                },
                kind: WarningKind::EmptyShorthandName,
            }]
        );
    }

    #[test]
    fn block_attribute_lines_with_empty_shorthand_names() {
        // Two consecutive block attribute lines whose shorthand contains runs
        // of delimiters used to abort a debug build: merging re-parsed the
        // synthesized shorthand, and the empty option names it re-encoded
        // raised `EmptyShorthandName` against a `debug_assert!` that claimed
        // the situation could not arise. The document now parses the same way
        // in both profiles, with the malformed shorthand reported once — as an
        // ordinary warning against the line that actually carried it.
        // See https://github.com/asciidoc-rs/asciidoc-parser/issues/1237.
        let mut p = Parser::default();
        let doc = p.parse("\\i\n[%%%%\t\t%%%f]\r\n[f]");

        let empty_shorthand_name_warnings = doc
            .warnings()
            .filter(|w| w.kind == WarningKind::EmptyShorthandName)
            .count();

        // Six delimiters name nothing: the four leading `%`, the `%` followed
        // only by tabs, and the two `%` after them. (The whitespace-only name
        // was silently accepted until
        // https://github.com/asciidoc-rs/asciidoc-parser/issues/1273.)
        assert_eq!(empty_shorthand_name_warnings, 6);

        assert!(doc.warnings().all(|w| w.location.data() == "%%%%\t\t%%%f"
            || w.kind == WarningKind::MissingBlockAfterTitleOrAttributeList));
    }

    #[test]
    fn whitespace_only_shorthand_id_does_not_shadow_a_real_one() {
        // A shorthand name made only of whitespace was accepted without a
        // warning and then surfaced as an empty ID. Because `id()` reports the
        // first shorthand item that starts with `#`, that empty ID hid a real
        // one declared later in the same attrlist.
        // See https://github.com/asciidoc-rs/asciidoc-parser/issues/1273.
        let mut p = Parser::default();
        let doc = p.parse("[x#\t#realid]\nhello");

        assert_eq!(doc.child_blocks().next().unwrap().id().unwrap(), "realid");

        assert_eq!(
            doc.warnings()
                .filter(|w| w.kind == WarningKind::EmptyShorthandName)
                .count(),
            1
        );
    }

    #[test]
    fn whitespace_only_shorthand_ids_do_not_collide_in_the_catalog() {
        // Each whitespace-only ID used to be registered in the ID catalog as
        // the empty string, so a second one reported `DuplicateId { id: "" }`.
        // See https://github.com/asciidoc-rs/asciidoc-parser/issues/1273.
        let mut p = Parser::default();
        let doc = p.parse("[x#\t]\nhello\n\n[y#\t]\nworld");

        assert!(doc.child_blocks().all(|b| b.id().is_none()));

        assert!(
            !doc.warnings()
                .any(|w| matches!(w.kind, WarningKind::DuplicateId { .. }))
        );

        assert_eq!(
            doc.warnings()
                .filter(|w| w.kind == WarningKind::EmptyShorthandName)
                .count(),
            2
        );
    }

    /// Parses `source`, checks that its first block has the ID `id`, and
    /// returns the location of each `MultipleShorthandIds` warning.
    fn multiple_id_warnings(source: &str, id: Option<&str>) -> Vec<(usize, String)> {
        let doc = Parser::default().parse(source);

        assert_eq!(doc.child_blocks().next().unwrap().id(), id, "{source:?}");

        doc.warnings()
            .filter(|w| w.kind == WarningKind::MultipleShorthandIds)
            .map(|w| (w.location.line(), w.location.data().to_owned()))
            .collect()
    }

    #[test]
    fn multiple_shorthand_ids_warn_and_keep_the_last() {
        // Each expectation is what Asciidoctor 2.0.26 logs as "multiple ids
        // detected in style attribute".
        // See https://github.com/asciidoc-rs/asciidoc-parser/issues/1772.
        for (source, id, expected) in [
            ("[#a#b]\npara", "b", vec![(1, "#a#b")]),
            // The same ID twice is still two IDs.
            ("[#a#a]\npara", "a", vec![(1, "#a#a")]),
            // One warning for each ID after the first.
            ("[#a#b#c]\npara", "c", vec![(1, "#a#b#c"), (1, "#a#b#c")]),
            // Other shorthand items do not separate the IDs.
            ("[quote#a.r%o#b.s]\npara", "b", vec![(1, "quote#a.r%o#b.s")]),
            ("[\"#a#b\"]\npara", "b", vec![(1, "\"#a#b\"")]),
            // An empty name between two IDs is not an ID.
            ("[#a##b]\npara", "b", vec![(1, "#a##b")]),
            // Each line is judged alone.
            ("[#a#b]\n[#c]\npara", "c", vec![(1, "#a#b")]),
            ("[#a]\n[#b#c]\npara", "c", vec![(2, "#b#c")]),
        ] {
            let expected: Vec<(usize, String)> = expected
                .into_iter()
                .map(|(line, data)| (line, data.to_owned()))
                .collect();

            assert_eq!(
                multiple_id_warnings(source, Some(id)),
                expected,
                "{source:?}"
            );
        }
    }

    #[test]
    fn single_shorthand_id_does_not_warn_of_multiple() {
        // Asciidoctor 2.0.26 logs no "multiple ids" warning for any of these.
        // See https://github.com/asciidoc-rs/asciidoc-parser/issues/1772.
        for (source, id) in [
            ("[#a.r%o]\npara", Some("a")),
            // An empty name is reported as such, not as a second ID.
            ("[#a#]\npara", Some("a")),
            ("[##a]\npara", Some("a")),
            // IDs on separate lines replace each other silently.
            ("[#a]\n[#b]\npara", Some("b")),
            ("[[a]]\n[#b]\npara", Some("b")),
            // A first positional that contains a space is not shorthand.
            ("[#a #b]\npara", None),
            // Only the first positional is shorthand.
            ("[quote,#a#b]\npara", None),
            // Formatted text and macros do not use the block shorthand.
            ("[#a#b]#text#", None),
            ("[#a#b]*text*", None),
            ("image:x.png[#a#b]", None),
            ("image::x.png[#a#b]", None),
        ] {
            assert_eq!(multiple_id_warnings(source, id), vec![], "{source:?}");
        }
    }

    #[test]
    fn multiple_shorthand_ids_do_not_warn_in_an_inline_attrlist() {
        // An inline list discards its warnings, so check the list itself.
        let p = Parser::default();

        let maw = crate::attributes::Attrlist::parse(
            crate::Span::new("#a#b"),
            &p,
            AttrlistContext::Inline,
        );

        assert_eq!(maw.item.item.id(), Some("b"));
        assert!(maw.warnings.is_empty());
    }

    /// Parses `source`, which must give no warnings, in the given context.
    fn parse_list(
        source: &'static str,
        context: AttrlistContext,
    ) -> crate::attributes::Attrlist<'static> {
        crate::attributes::Attrlist::parse(crate::Span::new(source), &Parser::default(), context)
            .unwrap_if_no_warnings()
            .item
    }

    /// The name and value of each named attribute in `attrlist`, in order.
    fn named_values<'a>(attrlist: &'a crate::attributes::Attrlist<'_>) -> Vec<(&'a str, &'a str)> {
        attrlist
            .attributes()
            .filter_map(|attr| Some((attr.name()?, attr.value())))
            .collect()
    }

    const ALL_CONTEXTS: [AttrlistContext; 3] = [
        AttrlistContext::Block,
        AttrlistContext::Inline,
        AttrlistContext::Macro,
    ];

    #[test]
    fn last_value_of_a_repeated_name_is_in_effect() {
        // Each expectation is what Asciidoctor 2.0.26's `AttributeList` gives.
        for (source, name, expected) in [
            ("role=a,role=b", "role", Some("b")),
            ("role=a,x=1,role=\"b\",y=2", "role", Some("b")),
            ("role=a,role=b,role=c", "role", Some("c")),
            // An empty value is a value.
            ("role=a,role=", "role", Some("")),
            // An unquoted `None` is skipped, so the earlier value stands.
            ("role=a,role=None", "role", Some("a")),
            ("role=None,role=a", "role", Some("a")),
            ("role=None", "role", None),
            ("role = None ,x=1", "role", None),
            // A quoted `None` is an ordinary value.
            ("role=a,role=\"None\"", "role", Some("None")),
            ("role=\"None\"", "role", Some("None")),
            ("role='None'", "role", Some("None")),
            ("id=a,id=b", "id", Some("b")),
            ("id=\"None\"", "id", Some("None")),
            ("title=a,title='None'", "title", Some("None")),
            ("title=None", "title", None),
            ("subs=quotes,subs=\"None\"", "subs", Some("None")),
            ("cols=\"1,2\",cols=3*", "cols", Some("3*")),
        ] {
            for context in ALL_CONTEXTS {
                let attrlist = parse_list(source, context);

                assert_eq!(
                    attrlist.named_attribute(name).map(|attr| attr.value()),
                    expected,
                    "{source:?} in {context:?}"
                );
            }
        }
    }

    #[test]
    fn accessors_read_the_last_of_a_repeated_name() {
        for context in ALL_CONTEXTS {
            let attrlist = parse_list("role=a b,id=i,title=t,role=c d,id=j,title=u", context);

            assert_eq!(attrlist.roles(), ["c", "d"]);
            assert_eq!(attrlist.block_roles(), ["c", "d"]);
            assert_eq!(attrlist.id(), Some("j"));
            assert_eq!(attrlist.title_attribute(), Some(("u", false)));

            assert_eq!(
                attrlist
                    .named_or_positional_attribute("title", 1)
                    .map(|attr| attr.value()),
                Some("u")
            );
        }
    }

    #[test]
    fn attributes_returns_every_entry_of_a_repeated_name() {
        for context in ALL_CONTEXTS {
            let attrlist = parse_list("role=a,x=1,role=b,role=None", context);

            assert_eq!(
                named_values(&attrlist),
                [("role", "a"), ("x", "1"), ("role", "b")]
            );
        }
    }

    #[test]
    fn options_of_every_entry_apply() {
        // Each expectation is what Asciidoctor 2.0.26's `AttributeList` gives.
        for (source, expected) in [
            ("opts=a,opts=b,options=c", vec!["a", "b", "c"]),
            ("options=a,opts=\"b,c\"", vec!["a", "b", "c"]),
            ("opts=a,opts=", vec!["a"]),
            ("opts=a,opts=None", vec!["a"]),
            ("opts=None", vec![]),
            ("opts=\"None\"", vec!["None"]),
            ("options=a,options='None'", vec!["a", "None"]),
        ] {
            for context in ALL_CONTEXTS {
                let attrlist = parse_list(source, context);
                assert_eq!(attrlist.options(), expected, "{source:?} in {context:?}");

                for option in &expected {
                    assert!(attrlist.has_option(option), "{source:?} in {context:?}");
                }
            }
        }
    }

    #[test]
    fn restoring_a_repeated_name_uses_the_last_ones_own_body() {
        use crate::attributes::element_attribute::MASKED_PIECE_PLACEHOLDER;

        let source = format!("role={MASKED_PIECE_PLACEHOLDER},role={MASKED_PIECE_PLACEHOLDER}");

        let attrlist = crate::attributes::Attrlist::parse(
            crate::Span::new(&source),
            &Parser::default(),
            AttrlistContext::Macro,
        )
        .unwrap_if_no_warnings()
        .item;

        assert_eq!(attrlist.named_attribute_token_offset("role"), Some(1));

        assert_eq!(
            attrlist.roles_with_token_offset(),
            [(MASKED_PIECE_PLACEHOLDER, 1)]
        );

        let restored = attrlist.into_owned_restoring(crate::Span::default(), &["a", "b"]);
        assert_eq!(restored.roles(), ["b"]);
    }

    #[test]
    fn repeated_names_across_block_attribute_lines() {
        // Each expectation is what Asciidoctor 2.0.26 gives a block.
        for (source, id, roles, options, title) in [
            ("[role=a,role=b]\n[.c]", None, vec!["b", "c"], vec![], None),
            (
                "[.c]\n[role=a,role=b]\n[.d]",
                None,
                vec!["b", "d"],
                vec![],
                None,
            ),
            ("[role=a,role=b]\n[role=c]", None, vec!["c"], vec![], None),
            ("[role=a,role=b]\n[role=]", None, vec![], vec![], None),
            ("[role=a]\n[role=None]", None, vec!["a"], vec![], None),
            (
                "[role=a]\n[role=\"None\"]",
                None,
                vec!["None"],
                vec![],
                None,
            ),
            ("[id=a,id=b]\n[id=c]", Some("c"), vec![], vec![], None),
            ("[id=a]\n[id=b,id=c]", Some("c"), vec![], vec![], None),
            ("[id=a,id=b]\n[x=1]", Some("b"), vec![], vec![], None),
            ("[title=a,title=b]", None, vec![], vec![], Some("b")),
            (
                "[title=a,title=b]\n[title=c]",
                None,
                vec![],
                vec![],
                Some("c"),
            ),
            (
                "[title=a]\n[title=b,title=c]",
                None,
                vec![],
                vec![],
                Some("c"),
            ),
            (
                "[opts=a]\n[opts=b]\n[options=c,opts=d]",
                None,
                vec![],
                vec!["a", "b", "c", "d"],
                None,
            ),
            (
                "[%a]\n[opts=b]\n[opts=]",
                None,
                vec![],
                vec!["a", "b"],
                None,
            ),
        ] {
            let doc = Parser::default().parse(&format!("{source}\n====\nx\n===="));
            let block = doc.child_blocks().next().unwrap();

            assert_eq!(block.id(), id, "{source:?}");
            assert_eq!(block.roles(), roles, "{source:?}");
            assert_eq!(block.options(), options, "{source:?}");
            assert_eq!(block.title(), title, "{source:?}");
        }
    }

    #[test]
    fn merging_lines_replaces_the_last_of_a_repeated_name() {
        let mut lines = crate::attributes::BlockAttributeLines::new(parse_list(
            "x=1,opts=a,x=2,role=r,role=s",
            AttrlistContext::Block,
        ));

        lines.push(parse_list("opts=b,x=3,role=t,y=4", AttrlistContext::Block));

        let merged = lines.finish();

        assert_eq!(
            named_values(&merged),
            [
                ("x", "1"),
                ("opts", "a"),
                ("x", "3"),
                ("role", "r"),
                ("role", "t"),
                ("y", "4"),
                ("opts", "b"),
            ]
        );
    }

    #[test]
    fn repeated_names_in_macros() {
        // Each expectation is Asciidoctor 2.0.26's output.
        for (source, expected) in [
            (
                "image:a.png[alt=x,alt=y,role=a,role=b,width=1,width=2]",
                "<span class=\"image b\"><img src=\"a.png\" alt=\"y\" width=\"2\"></span>",
            ),
            (
                "image:a.png[x,role=\"None\"]",
                "<span class=\"image None\"><img src=\"a.png\" alt=\"x\"></span>",
            ),
            (
                "image:a.png[x,role=None]",
                "<span class=\"image\"><img src=\"a.png\" alt=\"x\"></span>",
            ),
            (
                "link:u.html[t,role=a,role=b,id=i,id=j]",
                "<a href=\"u.html\" id=\"j\" class=\"b\">t</a>",
            ),
            (
                "link:u.html[t,window=w,opts=nofollow,opts=noopener]",
                "<a href=\"u.html\" target=\"w\" rel=\"nofollow noopener\">t</a>",
            ),
            (
                "link:u.html[t,role=+a+,role=+b+]",
                "<a href=\"u.html\" class=\"b\">t</a>",
            ),
            (
                "xref:foo[t,role=a,role='None']",
                "<a href=\"#foo\" class=\"None\">t</a>",
            ),
        ] {
            let doc = Parser::default().parse(source);

            assert_eq!(
                doc.child_blocks().next().unwrap().rendered_content(),
                Some(expected),
                "{source:?}"
            );
        }
    }

    #[test]
    fn repeated_names_on_blocks_and_includes() {
        use crate::{
            blocks::Block,
            tests::{fixtures::inline_file_handler::InlineFileHandler, prelude::*},
        };

        // Each expectation is what Asciidoctor 2.0.26 gives.
        for (source, expected) in [
            ("[subs=none,subs=quotes]\n*a* <b>", "<strong>a</strong> <b>"),
            ("[subs=quotes,subs=None]\n*a* <b>", "<strong>a</strong> <b>"),
        ] {
            let doc = Parser::default().parse(source);

            assert_eq!(
                doc.child_blocks().next().unwrap().rendered_content(),
                Some(expected),
                "{source:?}"
            );
        }

        let doc = Parser::default().parse("[cols=\"1,2\",cols=3*]\n|===\n|a |b |c\n|===");

        assert!(matches!(
            doc.child_blocks().next(),
            Some(Block::Table(table)) if table.columns().len() == 3
        ));

        let doc = Parser::default().parse(
            "[role=x,role=y,opts=muted]\nvideo::a.mp4[opts=autoplay,opts=loop,role=a,role=\"None\"]",
        );

        let media = doc.child_blocks().next().unwrap();
        assert_eq!(media.options(), ["muted", "autoplay", "loop"]);
        assert_eq!(media.roles(), ["None"]);

        let handler = InlineFileHandler::from_pairs([("a.txt", "one\ntwo\n")]);

        let doc = Parser::default()
            .with_safe_mode(crate::SafeMode::Safe)
            .with_include_file_handler(handler)
            .parse("include::a.txt[lines=1,lines=2]");

        assert_eq!(
            doc.child_blocks().next().unwrap().rendered_content(),
            Some("two")
        );
    }

    #[test]
    fn repeated_names_before_formatted_text() {
        // A documented divergence: Asciidoctor 2.0.26 takes the text before the
        // first comma as the role, giving the classes `role=a`, `role="None"`
        // and `role=None`. See `Attrlist::quoted_text_roles`. The crate reads a
        // full attribute list, with the rules it has everywhere else.
        for (source, expected) in [
            ("[role=a,role=b]#x#", "<span class=\"b\">x</span>"),
            ("[.a,role=b,role=c]#x#", "<span class=\"a c\">x</span>"),
            ("[role=\"None\"]#x#", "<span class=\"None\">x</span>"),
            ("[role=a,role=None]#x#", "<span class=\"a\">x</span>"),
        ] {
            let doc = Parser::default().parse(source);

            assert_eq!(
                doc.child_blocks().next().unwrap().rendered_content(),
                Some(expected),
                "{source:?}"
            );
        }
    }

    #[test]
    fn long_run_of_option_lines_is_linear() {
        crate::tests::linear_time::assert_roughly_linear("option lines", 4_000, |n| {
            let source = format!("{}para", "[opts=a]\n".repeat(n));
            let (doc, elapsed) = crate::tests::linear_time::timed_parse(&source);
            assert_eq!(doc.child_blocks().next().unwrap().options().len(), n);
            elapsed
        });
    }

    #[test]
    fn block_attribute_lines_block_style_before_finish() {
        let p = Parser::default();

        let parse = |source: &'static str| {
            crate::attributes::Attrlist::parse(crate::Span::new(source), &p, AttrlistContext::Block)
                .unwrap_if_no_warnings()
                .item
        };

        // While the first line's shorthand is unchanged, the style is read
        // from that line.
        let mut lines = crate::attributes::BlockAttributeLines::new(parse("comment.r"));
        assert_eq!(lines.block_style(), Some("comment"));

        lines.push(parse("%o"));
        assert_eq!(lines.block_style(), Some("comment"));

        // A later line that sets a style replaces it before the lines are
        // finished, and finishing reports the same style.
        lines.push(parse("source"));
        assert_eq!(lines.block_style(), Some("source"));
        assert_eq!(lines.finish().block_style(), Some("source"));

        let mut lines = crate::attributes::BlockAttributeLines::new(parse(".r"));
        assert_eq!(lines.block_style(), None);

        lines.push(parse("comment"));
        assert_eq!(lines.block_style(), Some("comment"));

        // Taking the roles out of the stored shorthand moves the style, here
        // because the space ahead of it is dropped.
        let mut lines = crate::attributes::BlockAttributeLines::new(parse("\tcomment.r%o"));
        assert_eq!(lines.block_style(), Some("comment"));

        lines.push(parse("role=s"));
        assert_eq!(lines.block_style(), Some("comment"));
        assert_eq!(lines.finish().block_style(), Some("comment"));
    }

    #[test]
    fn block_attribute_lines_change_what_is_known_of_the_first_positional() {
        // Each line below asks about the roles, the ID or the style of the
        // first positional attribute before a later line provides one, or asks
        // about them again after they have been removed.
        for (source, style, id, roles, options) in [
            // A positional attribute that arrives late.
            (
                "[role=a]\n[id=b]\n[s#c.d%e]",
                Some("s"),
                Some("c"),
                vec!["a", "d"],
                vec!["e"],
            ),
            (
                "[role=a]\n[role=]\n[s#c.d%e]\n[id=f]\n[role=g]",
                Some("s"),
                Some("f"),
                vec!["g"],
                vec!["e"],
            ),
            // No roles or ID at first, then shorthand that adds them.
            (
                "[s%e]\n[role=a]\n[id=b]\n[#c.d]\n[role=g]",
                Some("s"),
                Some("c"),
                vec!["g"],
                vec!["e"],
            ),
            (
                "[s%e]\n[id=b]\n[#c]\n[id=f]",
                Some("s"),
                Some("f"),
                vec![],
                vec!["e"],
            ),
            // Roles and an ID that are removed and then set again.
            (
                "[s#c.d%e]\n[role=a]\n[id=b]\n[role=g]\n[id=f]",
                Some("s"),
                Some("f"),
                vec!["g"],
                vec!["e"],
            ),
            (
                "[s#c.d%e]\n[role=]\n[.h]\n[role=g]\n[.i]",
                Some("s"),
                Some("c"),
                vec!["g", "i"],
                vec!["e"],
            ),
        ] {
            let doc = Parser::default().parse(&format!("{source}\npara\n"));
            let block = doc.child_blocks().next().unwrap();
            let attrlist = block.attrlist().unwrap();

            assert_eq!(attrlist.block_style(), style, "{source:?}");
            assert_eq!(block.id(), id, "{source:?}");
            assert_eq!(block.roles(), roles, "{source:?}");
            assert_eq!(block.options(), options, "{source:?}");
        }
    }

    #[test]
    fn block_attribute_lines_anchor_later_wins() {
        let p = Parser::default();

        let first = crate::attributes::Attrlist::parse(
            crate::Span::new("[id1]"),
            &p,
            AttrlistContext::Block,
        )
        .unwrap_if_no_warnings()
        .item;

        let later = crate::attributes::Attrlist::parse(
            crate::Span::new("[id2]"),
            &p,
            AttrlistContext::Block,
        )
        .unwrap_if_no_warnings()
        .item;

        assert_eq!(first.anchor(), Some("id1"));
        let mut lines = crate::attributes::BlockAttributeLines::new(first);
        lines.push(later);
        let first = lines.finish();
        assert_eq!(first.anchor(), Some("id2"));
    }

    #[test]
    fn block_attribute_lines_anchor_retained_when_later_has_none() {
        let p = Parser::default();

        let first = crate::attributes::Attrlist::parse(
            crate::Span::new("[id1]"),
            &p,
            AttrlistContext::Block,
        )
        .unwrap_if_no_warnings()
        .item;

        let later = crate::attributes::Attrlist::parse(
            crate::Span::new("foo=bar"),
            &p,
            AttrlistContext::Block,
        )
        .unwrap_if_no_warnings()
        .item;

        let mut lines = crate::attributes::BlockAttributeLines::new(first);
        lines.push(later);
        let first = lines.finish();
        assert_eq!(first.anchor(), Some("id1"));
        assert_eq!(first.named_attribute("foo").unwrap().value(), "bar");
    }

    #[test]
    fn block_attribute_lines_positions_account_for_named_entries() {
        // A later line whose positional is preceded by a named attribute must
        // merge at its Asciidoctor position (which counts the named entry), not
        // at its ordinal among unnamed entries. Here `Author2` is the later
        // line's *second* entry, so it replaces position 2 (`Author1`) rather
        // than merging into position 1 (`quote`); `Extra` is position 3.
        let p = Parser::default();

        let first = crate::attributes::Attrlist::parse(
            crate::Span::new("quote,Author1"),
            &p,
            AttrlistContext::Block,
        )
        .unwrap_if_no_warnings()
        .item;

        let later = crate::attributes::Attrlist::parse(
            crate::Span::new("width=300,Author2,Extra"),
            &p,
            AttrlistContext::Block,
        )
        .unwrap_if_no_warnings()
        .item;

        let mut lines = crate::attributes::BlockAttributeLines::new(first);
        lines.push(later);
        let first = lines.finish();

        assert_eq!(first.nth_attribute(1).unwrap().value(), "quote");
        assert_eq!(first.nth_attribute(2).unwrap().value(), "Author2");
        assert_eq!(first.nth_attribute(3).unwrap().value(), "Extra");
        assert_eq!(first.named_attribute("width").unwrap().value(), "300");
    }

    /// Merges block attribute lines, returning the name and value of each
    /// attribute in the result.
    fn merge_lines(sources: &[&'static str]) -> Vec<(Option<String>, String)> {
        let p = Parser::default();

        let mut attrlists = sources.iter().map(|source| {
            crate::attributes::Attrlist::parse(crate::Span::new(source), &p, AttrlistContext::Block)
                .unwrap_if_no_warnings()
                .item
        });

        let mut lines = crate::attributes::BlockAttributeLines::new(attrlists.next().unwrap());

        for later in attrlists {
            lines.push(later);
        }

        lines
            .finish()
            .attributes()
            .map(|attr| {
                (
                    attr.name().map(str::to_string),
                    attr.value_str().to_string(),
                )
            })
            .collect()
    }

    fn named(name: &str, value: &str) -> (Option<String>, String) {
        (Some(name.to_string()), value.to_string())
    }

    #[test]
    fn block_attribute_lines_replace_the_last_of_a_repeated_name() {
        assert_eq!(
            merge_lines(&["a=1,b=2,a=3", "a=4,c=5", "c=6"]),
            vec![
                named("a", "1"),
                named("b", "2"),
                named("a", "4"),
                named("c", "6"),
            ]
        );
    }

    #[test]
    fn block_attribute_lines_remove_every_role_attribute() {
        // An empty `role=` removes the role attributes of the lines above it,
        // and the attributes around them keep their order.
        assert_eq!(
            merge_lines(&["a=1,role=x,b=2,role=y", "role=,c=3", "b=4"]),
            vec![named("a", "1"), named("b", "4"), named("c", "3")]
        );
    }

    #[test]
    fn block_attribute_lines_add_a_role_after_removing_one() {
        // A role set after that is a new attribute, so it goes at the end.
        assert_eq!(
            merge_lines(&["role=x,a=1", "role=", "b=2", "role=y", "c=3,role=z"]),
            vec![
                named("a", "1"),
                named("b", "2"),
                named("role", "z"),
                named("c", "3"),
            ]
        );
    }

    #[test]
    fn blank_positions_of_a_block_line() {
        let p = Parser::default();

        for (source, expected) in [
            // A list with no entries has no blank one.
            ("", vec![]),
            ("quote", vec![]),
            ("quote,", vec![2]),
            ("quote,,C", vec![2]),
            ("quote, , C,,,D", vec![2, 4, 5]),
            (",", vec![1, 2]),
            (",A", vec![1]),
            (",b=None", vec![1]),
            // A named attribute, even one that is ignored, or an empty quoted
            // value does not leave its position blank.
            ("a=,b=None,\"\",''", vec![]),
        ] {
            let (_, blank) =
                crate::attributes::Attrlist::parse_block_line(crate::Span::new(source), &p);

            assert_eq!(blank, expected, "{source:?}");
        }
    }

    #[test]
    fn block_attribute_lines_clear_a_blank_position() {
        let p = Parser::default();

        let parse = |source: &'static str| {
            let (maw, blank) =
                crate::attributes::Attrlist::parse_block_line(crate::Span::new(source), &p);
            (maw.item.item, blank)
        };

        let (first, _) = parse("quote.r,A,C,a=1");
        let mut lines = crate::attributes::BlockAttributeLines::new(first);

        let (later, blank) = parse(",,D");
        lines.clear_positions(&blank);
        lines.push(later);

        // The position can be set again, and clearing an empty one does
        // nothing.
        let (later, blank) = parse(",B,,,");
        lines.clear_positions(&blank);
        lines.push(later);

        let merged = lines.finish();
        assert_eq!(merged.block_style(), Some("quote"));
        assert_eq!(merged.roles(), vec!["r"]);
        assert_eq!(merged.nth_attribute(2).unwrap().value(), "B");
        assert!(merged.nth_attribute(3).is_none());
        assert_eq!(merged.named_attribute("a").unwrap().value(), "1");
        assert_eq!(merged.attributes().count(), 3);
    }

    #[test]
    fn entries_after_multibyte_text_and_line_breaks() {
        // Each entry is found by its byte offset in the list, both when the
        // list is read straight from the source and when an attribute
        // reference has been replaced in it.
        let p = Parser::default().with_intrinsic_attribute(
            "v",
            "é",
            crate::parser::ModificationContext::Anywhere,
        );

        for source in [
            "é=ü,\n b=\"é, ü\" , é,,c=é",
            "é=ü,\n b=\"{v}, ü\" , {v},,c={v}",
        ] {
            let maw = crate::attributes::Attrlist::parse(
                crate::Span::new(source),
                &p,
                AttrlistContext::Block,
            );

            let attrlist = maw.item.item;
            assert_eq!(attrlist.named_attribute("é").unwrap().value(), "ü");
            assert_eq!(attrlist.named_attribute("b").unwrap().value(), "é, ü");
            assert_eq!(attrlist.nth_attribute(3).unwrap().value(), "é");
            assert_eq!(attrlist.named_attribute("c").unwrap().value(), "é");
            assert_eq!(attrlist.attributes().count(), 4);

            assert!(maw.warnings.is_empty());
        }
    }

    #[test]
    fn anchor_syntax() {
        let p = Parser::default();

        let maw = crate::attributes::Attrlist::parse(
            crate::Span::new("[notice]"),
            &p,
            AttrlistContext::Inline,
        );

        let mi = maw.item.clone();

        assert_eq!(
            mi.item,
            Attrlist {
                attributes: &[],
                anchor: Some("notice"),
                source: Span {
                    data: "[notice]",
                    line: 1,
                    col: 1,
                    offset: 0
                }
            }
        );

        assert_eq!(
            mi.after,
            Span {
                data: "",
                line: 1,
                col: 9,
                offset: 8
            }
        );

        assert!(maw.warnings.is_empty());
    }

    mod id {
        use crate::{attributes::AttrlistContext, tests::prelude::*};

        #[test]
        fn via_shorthand_syntax() {
            let p = Parser::default();

            let mi = crate::attributes::Attrlist::parse(
                crate::Span::new("#goals"),
                &p,
                AttrlistContext::Inline,
            )
            .unwrap_if_no_warnings();

            assert_eq!(
                mi.item,
                Attrlist {
                    attributes: &[ElementAttribute {
                        name: None,
                        shorthand_items: &["#goals"],
                        value: "#goals"
                    }],
                    anchor: None,
                    source: Span {
                        data: "#goals",
                        line: 1,
                        col: 1,
                        offset: 0
                    }
                }
            );

            assert!(mi.item.named_attribute("foo").is_none());
            assert!(mi.item.named_or_positional_attribute("foo", 0).is_none());
            assert_eq!(mi.item.id().unwrap(), "goals");
            assert!(mi.item.roles().is_empty());
            assert!(mi.item.block_style().is_none());

            assert_eq!(
                mi.item.span(),
                Span {
                    data: "#goals",
                    line: 1,
                    col: 1,
                    offset: 0
                }
            );

            assert_eq!(
                mi.after,
                Span {
                    data: "",
                    line: 1,
                    col: 7,
                    offset: 6
                }
            );
        }

        #[test]
        fn via_named_attribute() {
            let p = Parser::default();

            let mi = crate::attributes::Attrlist::parse(
                crate::Span::new("foo=bar,id=goals"),
                &p,
                AttrlistContext::Inline,
            )
            .unwrap_if_no_warnings();

            assert_eq!(
                mi.item,
                Attrlist {
                    attributes: &[
                        ElementAttribute {
                            name: Some("foo"),
                            shorthand_items: &[],
                            value: "bar"
                        },
                        ElementAttribute {
                            name: Some("id"),
                            shorthand_items: &[],
                            value: "goals"
                        },
                    ],
                    anchor: None,
                    source: Span {
                        data: "foo=bar,id=goals",
                        line: 1,
                        col: 1,
                        offset: 0
                    }
                }
            );

            assert_eq!(
                mi.item.named_attribute("foo").unwrap(),
                ElementAttribute {
                    name: Some("foo"),
                    shorthand_items: &[],
                    value: "bar"
                }
            );

            assert_eq!(
                mi.item.named_attribute("id").unwrap(),
                ElementAttribute {
                    name: Some("id"),
                    shorthand_items: &[],
                    value: "goals"
                }
            );

            assert_eq!(mi.item.id().unwrap(), "goals");
            assert!(mi.item.roles().is_empty());
            assert!(mi.item.block_style().is_none());

            assert_eq!(
                mi.after,
                Span {
                    data: "",
                    line: 1,
                    col: 17,
                    offset: 16
                }
            );
        }

        #[test]
        fn via_block_anchor_syntax() {
            let p = Parser::default();

            let mi = crate::attributes::Attrlist::parse(
                crate::Span::new("[goals]"),
                &p,
                AttrlistContext::Inline,
            )
            .unwrap_if_no_warnings();

            assert_eq!(
                mi.item,
                Attrlist {
                    attributes: &[],
                    anchor: Some("goals"),
                    source: Span {
                        data: "[goals]",
                        line: 1,
                        col: 1,
                        offset: 0
                    }
                }
            );

            assert_eq!(mi.item.id().unwrap(), "goals");

            assert_eq!(
                mi.after,
                Span {
                    data: "",
                    line: 1,
                    col: 8,
                    offset: 7
                }
            );
        }

        #[test]
        fn shorthand_only_first_attribute() {
            let p = Parser::default();

            let mi = crate::attributes::Attrlist::parse(
                crate::Span::new("foo,blah#goals"),
                &p,
                AttrlistContext::Inline,
            )
            .unwrap_if_no_warnings();

            assert_eq!(
                mi.item,
                Attrlist {
                    attributes: &[
                        ElementAttribute {
                            name: None,
                            shorthand_items: &["foo"],
                            value: "foo"
                        },
                        ElementAttribute {
                            name: None,
                            shorthand_items: &[],
                            value: "blah#goals"
                        },
                    ],
                    anchor: None,
                    source: Span {
                        data: "foo,blah#goals",
                        line: 1,
                        col: 1,
                        offset: 0
                    }
                }
            );

            assert!(mi.item.id().is_none());
            assert!(mi.item.roles().is_empty());
            assert_eq!(mi.item.block_style().unwrap(), "foo");

            assert_eq!(
                mi.after,
                Span {
                    data: "",
                    line: 1,
                    col: 15,
                    offset: 14
                }
            );
        }
    }

    mod roles {
        use crate::{attributes::AttrlistContext, tests::prelude::*};

        #[test]
        fn via_shorthand_syntax() {
            let p = Parser::default();

            let mi = crate::attributes::Attrlist::parse(
                crate::Span::new(".rolename"),
                &p,
                AttrlistContext::Inline,
            )
            .unwrap_if_no_warnings();

            assert_eq!(
                mi.item,
                Attrlist {
                    attributes: &[ElementAttribute {
                        name: None,
                        shorthand_items: &[".rolename"],
                        value: ".rolename"
                    }],
                    anchor: None,
                    source: Span {
                        data: ".rolename",
                        line: 1,
                        col: 1,
                        offset: 0
                    }
                }
            );

            assert!(mi.item.named_attribute("foo").is_none());
            assert!(mi.item.named_or_positional_attribute("foo", 0).is_none());

            let roles = mi.item.roles();
            let mut roles = roles.iter();
            assert_eq!(roles.next().unwrap(), &"rolename");
            assert!(roles.next().is_none());

            assert!(mi.item.block_style().is_none());

            assert_eq!(
                mi.item.span(),
                Span {
                    data: ".rolename",
                    line: 1,
                    col: 1,
                    offset: 0
                }
            );

            assert_eq!(
                mi.after,
                Span {
                    data: "",
                    line: 1,
                    col: 10,
                    offset: 9
                }
            );
        }

        #[test]
        fn via_shorthand_syntax_trim_trailing_whitespace() {
            let p = Parser::default();

            let mi = crate::attributes::Attrlist::parse(
                crate::Span::new(".rolename "),
                &p,
                AttrlistContext::Inline,
            )
            .unwrap_if_no_warnings();

            assert_eq!(
                mi.item,
                Attrlist {
                    attributes: &[ElementAttribute {
                        name: None,
                        shorthand_items: &[".rolename"],
                        value: ".rolename"
                    }],
                    anchor: None,
                    source: Span {
                        data: ".rolename ",
                        line: 1,
                        col: 1,
                        offset: 0
                    }
                }
            );

            assert!(mi.item.named_attribute("foo").is_none());
            assert!(mi.item.named_or_positional_attribute("foo", 0).is_none());

            let roles = mi.item.roles();
            let mut roles = roles.iter();

            assert_eq!(roles.next().unwrap(), &"rolename");
            assert!(roles.next().is_none());

            assert!(mi.item.block_style().is_none());

            assert_eq!(
                mi.item.span(),
                Span {
                    data: ".rolename ",
                    line: 1,
                    col: 1,
                    offset: 0
                }
            );

            assert_eq!(
                mi.after,
                Span {
                    data: "",
                    line: 1,
                    col: 11,
                    offset: 10
                }
            );
        }

        #[test]
        fn multiple_roles_via_shorthand_syntax() {
            let p = Parser::default();

            let mi = crate::attributes::Attrlist::parse(
                crate::Span::new(".role1.role2.role3"),
                &p,
                AttrlistContext::Inline,
            )
            .unwrap_if_no_warnings();

            assert_eq!(
                mi.item,
                Attrlist {
                    attributes: &[ElementAttribute {
                        name: None,
                        shorthand_items: &[".role1", ".role2", ".role3"],
                        value: ".role1.role2.role3"
                    }],
                    anchor: None,
                    source: Span {
                        data: ".role1.role2.role3",
                        line: 1,
                        col: 1,
                        offset: 0
                    }
                }
            );

            assert!(mi.item.named_attribute("foo").is_none());
            assert!(mi.item.named_or_positional_attribute("foo", 0).is_none());

            let roles = mi.item.roles();
            let mut roles = roles.iter();
            assert_eq!(roles.next().unwrap(), &"role1");
            assert_eq!(roles.next().unwrap(), &"role2");
            assert_eq!(roles.next().unwrap(), &"role3");
            assert!(roles.next().is_none());

            assert!(mi.item.block_style().is_none());

            assert_eq!(
                mi.item.span(),
                Span {
                    data: ".role1.role2.role3",
                    line: 1,
                    col: 1,
                    offset: 0
                }
            );

            assert_eq!(
                mi.after,
                Span {
                    data: "",
                    line: 1,
                    col: 19,
                    offset: 18
                }
            );
        }

        #[test]
        fn multiple_roles_via_shorthand_syntax_trim_whitespace() {
            let p = Parser::default();

            let mi = crate::attributes::Attrlist::parse(
                crate::Span::new(".role1 .role2 .role3 "),
                &p,
                AttrlistContext::Inline,
            )
            .unwrap_if_no_warnings();

            assert_eq!(
                mi.item,
                Attrlist {
                    attributes: &[ElementAttribute {
                        name: None,
                        shorthand_items: &[".role1", ".role2", ".role3"],
                        value: ".role1 .role2 .role3"
                    }],
                    anchor: None,
                    source: Span {
                        data: ".role1 .role2 .role3 ",
                        line: 1,
                        col: 1,
                        offset: 0
                    }
                }
            );

            assert!(mi.item.named_attribute("foo").is_none());
            assert!(mi.item.named_or_positional_attribute("foo", 0).is_none());

            let roles = mi.item.roles();
            let mut roles = roles.iter();
            assert_eq!(roles.next().unwrap(), &"role1");
            assert_eq!(roles.next().unwrap(), &"role2");
            assert_eq!(roles.next().unwrap(), &"role3");
            assert!(roles.next().is_none());

            assert!(mi.item.block_style().is_none());

            assert_eq!(
                mi.item.span(),
                Span {
                    data: ".role1 .role2 .role3 ",
                    line: 1,
                    col: 1,
                    offset: 0
                }
            );

            assert_eq!(
                mi.after,
                Span {
                    data: "",
                    line: 1,
                    col: 22,
                    offset: 21
                }
            );
        }

        #[test]
        fn via_named_attribute() {
            let p = Parser::default();

            let mi = crate::attributes::Attrlist::parse(
                crate::Span::new("foo=bar,role=role1"),
                &p,
                AttrlistContext::Inline,
            )
            .unwrap_if_no_warnings();

            assert_eq!(
                mi.item,
                Attrlist {
                    attributes: &[
                        ElementAttribute {
                            name: Some("foo"),
                            shorthand_items: &[],
                            value: "bar"
                        },
                        ElementAttribute {
                            name: Some("role"),
                            shorthand_items: &[],
                            value: "role1"
                        },
                    ],
                    anchor: None,
                    source: Span {
                        data: "foo=bar,role=role1",
                        line: 1,
                        col: 1,
                        offset: 0
                    }
                }
            );

            assert_eq!(
                mi.item.named_attribute("foo").unwrap(),
                ElementAttribute {
                    name: Some("foo"),
                    shorthand_items: &[],
                    value: "bar"
                }
            );

            assert_eq!(
                mi.item.named_attribute("role").unwrap(),
                ElementAttribute {
                    name: Some("role"),
                    shorthand_items: &[],
                    value: "role1"
                }
            );

            let roles = mi.item.roles();
            let mut roles = roles.iter();
            assert_eq!(roles.next().unwrap(), &"role1");
            assert!(roles.next().is_none());

            assert!(mi.item.block_style().is_none());

            assert_eq!(
                mi.after,
                Span {
                    data: "",
                    line: 1,
                    col: 19,
                    offset: 18
                }
            );
        }

        #[test]
        fn multiple_roles_via_named_attribute() {
            let p = Parser::default();

            let mi = crate::attributes::Attrlist::parse(
                crate::Span::new("foo=bar,role=role1 role2   role3 "),
                &p,
                AttrlistContext::Inline,
            )
            .unwrap_if_no_warnings();

            assert_eq!(
                mi.item,
                Attrlist {
                    attributes: &[
                        ElementAttribute {
                            name: Some("foo"),
                            shorthand_items: &[],
                            value: "bar"
                        },
                        ElementAttribute {
                            name: Some("role"),
                            shorthand_items: &[],
                            value: "role1 role2   role3"
                        },
                    ],
                    anchor: None,
                    source: Span {
                        data: "foo=bar,role=role1 role2   role3 ",
                        line: 1,
                        col: 1,
                        offset: 0
                    }
                }
            );

            assert_eq!(
                mi.item.named_attribute("foo").unwrap(),
                ElementAttribute {
                    name: Some("foo"),
                    shorthand_items: &[],
                    value: "bar"
                }
            );

            assert_eq!(
                mi.item.named_attribute("role").unwrap(),
                ElementAttribute {
                    name: Some("role"),
                    shorthand_items: &[],
                    value: "role1 role2   role3"
                }
            );

            let roles = mi.item.roles();
            let mut roles = roles.iter();
            assert_eq!(roles.next().unwrap(), &"role1");
            assert_eq!(roles.next().unwrap(), &"role2");
            assert_eq!(roles.next().unwrap(), &"role3");
            assert!(roles.next().is_none());

            assert!(mi.item.block_style().is_none());

            assert_eq!(
                mi.after,
                Span {
                    data: "",
                    line: 1,
                    col: 34,
                    offset: 33
                }
            );
        }

        #[test]
        fn shorthand_role_and_named_attribute_role() {
            let p = Parser::default();

            let mi = crate::attributes::Attrlist::parse(
                crate::Span::new("#foo.sh1.sh2,role=na1 na2   na3 "),
                &p,
                AttrlistContext::Inline,
            )
            .unwrap_if_no_warnings();

            assert_eq!(
                mi.item,
                Attrlist {
                    attributes: &[
                        ElementAttribute {
                            name: None,
                            shorthand_items: &["#foo", ".sh1", ".sh2"],
                            value: "#foo.sh1.sh2"
                        },
                        ElementAttribute {
                            name: Some("role"),
                            shorthand_items: &[],
                            value: "na1 na2   na3"
                        },
                    ],
                    anchor: None,
                    source: Span {
                        data: "#foo.sh1.sh2,role=na1 na2   na3 ",
                        line: 1,
                        col: 1,
                        offset: 0
                    }
                }
            );

            assert!(mi.item.named_attribute("foo").is_none());

            assert_eq!(
                mi.item.named_attribute("role").unwrap(),
                ElementAttribute {
                    name: Some("role"),
                    shorthand_items: &[],
                    value: "na1 na2   na3"
                }
            );

            let roles = mi.item.roles();
            let mut roles = roles.iter();
            assert_eq!(roles.next().unwrap(), &"sh1");
            assert_eq!(roles.next().unwrap(), &"sh2");
            assert_eq!(roles.next().unwrap(), &"na1");
            assert_eq!(roles.next().unwrap(), &"na2");
            assert_eq!(roles.next().unwrap(), &"na3");
            assert!(roles.next().is_none());

            assert!(mi.item.block_style().is_none());

            assert_eq!(
                mi.after,
                Span {
                    data: "",
                    line: 1,
                    col: 33,
                    offset: 32
                }
            );
        }

        #[test]
        fn shorthand_only_first_attribute() {
            let p = Parser::default();

            let mi = crate::attributes::Attrlist::parse(
                crate::Span::new("foo,blah.rolename"),
                &p,
                AttrlistContext::Inline,
            )
            .unwrap_if_no_warnings();

            assert_eq!(
                mi.item,
                Attrlist {
                    attributes: &[
                        ElementAttribute {
                            name: None,
                            shorthand_items: &["foo"],
                            value: "foo"
                        },
                        ElementAttribute {
                            name: None,
                            shorthand_items: &[],
                            value: "blah.rolename"
                        },
                    ],
                    anchor: None,
                    source: Span {
                        data: "foo,blah.rolename",
                        line: 1,
                        col: 1,
                        offset: 0
                    }
                }
            );

            let roles = mi.item.roles();
            assert_eq!(roles.iter().len(), 0);

            assert_eq!(mi.item.block_style().unwrap(), "foo");

            assert_eq!(
                mi.after,
                Span {
                    data: "",
                    line: 1,
                    col: 18,
                    offset: 17
                }
            );
        }

        #[test]
        fn quoted_first_positional_becomes_verbatim_role() {
            let p = Parser::default();

            // A quote-delimited first positional carries no shorthand role or
            // block style, so `quoted_text_fallback_role` recovers it verbatim
            // (quotes included), mirroring Asciidoctor's
            // `parse_quoted_text_attributes`.
            let mi = crate::attributes::Attrlist::parse(
                crate::Span::new("'role'"),
                &p,
                AttrlistContext::Inline,
            )
            .unwrap_if_no_warnings();

            assert!(mi.item.roles().is_empty());
            assert!(mi.item.block_style().is_none());
            assert_eq!(mi.item.quoted_text_fallback_role().unwrap(), "'role'");

            // Only the first positional (the source up to the first comma) is
            // considered, mirroring Asciidoctor's
            // `parse_quoted_text_attributes`.
            let mi = crate::attributes::Attrlist::parse(
                crate::Span::new("'role',keep=dropped"),
                &p,
                AttrlistContext::Inline,
            )
            .unwrap_if_no_warnings();

            assert_eq!(mi.item.quoted_text_fallback_role().unwrap(), "'role'");

            // The comma boundary is applied to the raw source, matching
            // Asciidoctor's `str.slice 0, (str.index ',')`, so a comma inside
            // the quotes truncates the role there too rather than
            // being kept as quoted content.
            let mi = crate::attributes::Attrlist::parse(
                crate::Span::new("'a,b'"),
                &p,
                AttrlistContext::Inline,
            )
            .unwrap_if_no_warnings();

            assert_eq!(mi.item.quoted_text_fallback_role().unwrap(), "'a");

            // An unquoted positional is handled by the normal block-style path,
            // so there is no fallback role to recover.
            let mi = crate::attributes::Attrlist::parse(
                crate::Span::new("role"),
                &p,
                AttrlistContext::Inline,
            )
            .unwrap_if_no_warnings();

            assert!(mi.item.quoted_text_fallback_role().is_none());

            // A named-only or otherwise position-1-less attribute list has no
            // first positional attribute, so there is nothing to recover.
            let mi = crate::attributes::Attrlist::parse(
                crate::Span::new("id=x"),
                &p,
                AttrlistContext::Inline,
            )
            .unwrap_if_no_warnings();

            assert!(mi.item.quoted_text_fallback_role().is_none());
        }

        #[test]
        fn an_owned_list_keeps_the_text_it_was_parsed_from() {
            let p = Parser::default();

            // `into_owned` re-tags a list parsed from a temporary with a
            // *coarser* source span — the inline AST builder's case, where the
            // attrlist text is the escaped or attribute-expanded bytes of a
            // match string and the span is only a location tag.
            // This is the one accessor that reads the list's own text rather
            // than a parsed attribute, so it reads the kept copy: recovering
            // the raw span's `'a<b'` here would drop the escaping the string
            // pipeline's own rendered `class` carries.
            let escaped = "'a&lt;b'";

            let owned = crate::attributes::Attrlist::parse(
                crate::Span::new(escaped),
                &p,
                AttrlistContext::Inline,
            )
            .unwrap_if_no_warnings()
            .item
            .into_owned(crate::Span::new("'a<b'"));

            assert_eq!(owned.quoted_text_fallback_role().unwrap(), escaped);

            // The location tag is the span it was re-tagged with, unchanged.
            assert_eq!(owned.span().data(), "'a<b'");
        }

        #[test]
        fn quoted_first_positional_reads_the_substituted_text() {
            // `parse` expands attribute references over the whole list before
            // splitting it, so every *parsed* field is already expanded. The
            // verbatim role must come from those same expanded bytes:
            // Asciidoctor's `parse_quoted_text_attributes` runs
            // `sub_attributes` over the list and *then* takes the first
            // positional verbatim, and it does so regardless of the enclosing
            // block's `subs` list.
            let p = crate::Parser::default().with_intrinsic_attribute(
                "myrole",
                "highlight",
                crate::parser::ModificationContext::Anywhere,
            );

            let mi = crate::attributes::Attrlist::parse(
                crate::Span::new("'{myrole}'"),
                &p,
                AttrlistContext::Inline,
            )
            .unwrap_if_no_warnings();

            assert_eq!(mi.item.quoted_text_fallback_role().unwrap(), "'highlight'");

            // The comma boundary is applied *after* the substitution, so an
            // expansion that introduces one truncates the role there too.
            let p = crate::Parser::default().with_intrinsic_attribute(
                "commarole",
                "a,b",
                crate::parser::ModificationContext::Anywhere,
            );

            let mi = crate::attributes::Attrlist::parse(
                crate::Span::new("'{commarole}'"),
                &p,
                AttrlistContext::Inline,
            )
            .unwrap_if_no_warnings();

            assert_eq!(mi.item.quoted_text_fallback_role().unwrap(), "'a");

            // A missing attribute is left alone under the default
            // `attribute-missing=skip`, so the substitution is a no-op and the
            // source's own bytes still serve.
            let mi = crate::attributes::Attrlist::parse(
                crate::Span::new("'{missing}'"),
                &crate::Parser::default(),
                AttrlistContext::Inline,
            )
            .unwrap_if_no_warnings();

            assert_eq!(mi.item.quoted_text_fallback_role().unwrap(), "'{missing}'");
        }

        fn quoted_text_roles_of(source: &str) -> Vec<String> {
            let p = Parser::default();

            let mi = crate::attributes::Attrlist::parse(
                crate::Span::new(source),
                &p,
                AttrlistContext::Inline,
            )
            .unwrap_if_no_warnings();

            mi.item
                .quoted_text_roles()
                .into_iter()
                .map(str::to_owned)
                .collect()
        }

        #[test]
        fn quoted_text_roles_reads_a_bare_first_positional_as_a_role() {
            assert_eq!(quoted_text_roles_of("x"), ["x"]);
            assert_eq!(quoted_text_roles_of("x.y"), ["x", "y"]);
            assert_eq!(quoted_text_roles_of("x,role=r"), ["x", "r"]);
            assert_eq!(quoted_text_roles_of("x#a"), ["x"]);
        }

        #[test]
        fn quoted_text_roles_splits_one_role_per_entry() {
            // A bare `x  y` is one block style and one `class` entry, kept as
            // written for the HTML; the public list splits it into roles.
            assert_eq!(quoted_text_roles_of("x  y"), ["x", "y"]);
            assert_eq!(quoted_text_roles_of(".a,role=b  c"), ["a", "b", "c"]);
        }

        #[test]
        fn quoted_text_roles_splits_on_any_html_whitespace() {
            // A browser reads a tab in `class` as a separator, so the roles
            // split there too, from a bare positional and a `role=` value
            // alike.
            assert_eq!(quoted_text_roles_of("x\ty"), ["x", "y"]);
            assert_eq!(quoted_text_roles_of(".a,role=b\tc"), ["a", "b", "c"]);
        }

        #[test]
        fn quoted_text_roles_falls_back_to_a_quoted_first_positional() {
            assert_eq!(quoted_text_roles_of("\"q\""), ["\"q\""]);
        }

        #[test]
        fn quoted_text_roles_has_no_fallback_when_the_list_assigns_an_id() {
            assert!(quoted_text_roles_of("#a").is_empty());
            assert!(quoted_text_roles_of("\"q\",id=a").is_empty());
        }
    }

    mod options {
        use crate::{attributes::AttrlistContext, tests::prelude::*};

        #[test]
        fn via_shorthand_syntax() {
            let p = Parser::default();

            let mi = crate::attributes::Attrlist::parse(
                crate::Span::new("%option"),
                &p,
                AttrlistContext::Inline,
            )
            .unwrap_if_no_warnings();

            assert_eq!(
                mi.item,
                Attrlist {
                    attributes: &[ElementAttribute {
                        name: None,
                        shorthand_items: &["%option"],
                        value: "%option"
                    }],
                    anchor: None,
                    source: Span {
                        data: "%option",
                        line: 1,
                        col: 1,
                        offset: 0
                    }
                }
            );

            assert!(mi.item.named_attribute("foo").is_none());
            assert!(mi.item.named_or_positional_attribute("foo", 0).is_none());

            let options = mi.item.options();
            let mut options = options.iter();
            assert_eq!(options.next().unwrap(), &"option",);
            assert!(options.next().is_none());

            assert!(mi.item.has_option("option"));
            assert!(!mi.item.has_option("option1"));

            assert_eq!(
                mi.item.span(),
                Span {
                    data: "%option",
                    line: 1,
                    col: 1,
                    offset: 0
                }
            );

            assert_eq!(
                mi.after,
                Span {
                    data: "",
                    line: 1,
                    col: 8,
                    offset: 7
                }
            );
        }

        #[test]
        fn multiple_options_via_shorthand_syntax() {
            let p = Parser::default();

            let mi = crate::attributes::Attrlist::parse(
                crate::Span::new("%option1%option2%option3"),
                &p,
                AttrlistContext::Inline,
            )
            .unwrap_if_no_warnings();

            assert_eq!(
                mi.item,
                Attrlist {
                    attributes: &[ElementAttribute {
                        name: None,
                        shorthand_items: &["%option1", "%option2", "%option3",],
                        value: "%option1%option2%option3"
                    }],
                    anchor: None,
                    source: Span {
                        data: "%option1%option2%option3",
                        line: 1,
                        col: 1,
                        offset: 0
                    }
                }
            );

            assert!(mi.item.named_attribute("foo").is_none());
            assert!(mi.item.named_or_positional_attribute("foo", 0).is_none());

            let options = mi.item.options();
            let mut options = options.iter();
            assert_eq!(options.next().unwrap(), &"option1");
            assert_eq!(options.next().unwrap(), &"option2");
            assert_eq!(options.next().unwrap(), &"option3");
            assert!(options.next().is_none());

            assert!(mi.item.has_option("option1"));
            assert!(mi.item.has_option("option2"));
            assert!(mi.item.has_option("option3"));
            assert!(!mi.item.has_option("option4"));

            assert_eq!(
                mi.item.span(),
                Span {
                    data: "%option1%option2%option3",
                    line: 1,
                    col: 1,
                    offset: 0
                }
            );

            assert_eq!(
                mi.after,
                Span {
                    data: "",
                    line: 1,
                    col: 25,
                    offset: 24
                }
            );
        }

        #[test]
        fn via_options_attribute() {
            let p = Parser::default();

            let mi = crate::attributes::Attrlist::parse(
                crate::Span::new("foo=bar,options=option1"),
                &p,
                AttrlistContext::Inline,
            )
            .unwrap_if_no_warnings();

            assert_eq!(
                mi.item,
                Attrlist {
                    attributes: &[
                        ElementAttribute {
                            name: Some("foo"),
                            shorthand_items: &[],
                            value: "bar"
                        },
                        ElementAttribute {
                            name: Some("options"),
                            shorthand_items: &[],
                            value: "option1"
                        },
                    ],
                    anchor: None,
                    source: Span {
                        data: "foo=bar,options=option1",
                        line: 1,
                        col: 1,
                        offset: 0
                    }
                }
            );

            assert_eq!(
                mi.item.named_attribute("foo").unwrap(),
                ElementAttribute {
                    name: Some("foo"),
                    shorthand_items: &[],
                    value: "bar"
                }
            );

            assert_eq!(
                mi.item.named_attribute("options").unwrap(),
                ElementAttribute {
                    name: Some("options"),
                    shorthand_items: &[],
                    value: "option1"
                }
            );

            let options = mi.item.options();
            let mut options = options.iter();
            assert_eq!(options.next().unwrap(), &"option1");
            assert!(options.next().is_none());

            assert!(mi.item.has_option("option1"));
            assert!(!mi.item.has_option("option2"));

            assert_eq!(
                mi.after,
                Span {
                    data: "",
                    line: 1,
                    col: 24,
                    offset: 23
                }
            );
        }

        #[test]
        fn via_opts_attribute() {
            let p = Parser::default();

            let mi = crate::attributes::Attrlist::parse(
                crate::Span::new("foo=bar,opts=option1"),
                &p,
                AttrlistContext::Inline,
            )
            .unwrap_if_no_warnings();

            assert_eq!(
                mi.item,
                Attrlist {
                    attributes: &[
                        ElementAttribute {
                            name: Some("foo"),
                            shorthand_items: &[],
                            value: "bar"
                        },
                        ElementAttribute {
                            name: Some("opts"),
                            shorthand_items: &[],
                            value: "option1"
                        },
                    ],
                    anchor: None,
                    source: Span {
                        data: "foo=bar,opts=option1",
                        line: 1,
                        col: 1,
                        offset: 0
                    }
                }
            );

            assert_eq!(
                mi.item.named_attribute("foo").unwrap(),
                ElementAttribute {
                    name: Some("foo"),
                    shorthand_items: &[],
                    value: "bar"
                }
            );

            assert_eq!(
                mi.item.named_attribute("opts").unwrap(),
                ElementAttribute {
                    name: Some("opts"),
                    shorthand_items: &[],
                    value: "option1"
                }
            );

            let options = mi.item.options();
            let mut options = options.iter();
            assert_eq!(options.next().unwrap(), &"option1");
            assert!(options.next().is_none());

            assert!(!mi.item.has_option("option"));
            assert!(mi.item.has_option("option1"));
            assert!(!mi.item.has_option("option2"));

            assert_eq!(
                mi.after,
                Span {
                    data: "",
                    line: 1,
                    col: 21,
                    offset: 20
                }
            );
        }

        #[test]
        fn multiple_options_via_named_attribute() {
            let p = Parser::default();

            let mi = crate::attributes::Attrlist::parse(
                crate::Span::new("foo=bar,options=\"option1,option2,option3\""),
                &p,
                AttrlistContext::Inline,
            )
            .unwrap_if_no_warnings();

            assert_eq!(
                mi.item,
                Attrlist {
                    attributes: &[
                        ElementAttribute {
                            name: Some("foo"),
                            shorthand_items: &[],
                            value: "bar"
                        },
                        ElementAttribute {
                            name: Some("options"),
                            shorthand_items: &[],
                            value: "option1,option2,option3"
                        },
                    ],
                    anchor: None,
                    source: Span {
                        data: "foo=bar,options=\"option1,option2,option3\"",
                        line: 1,
                        col: 1,
                        offset: 0
                    }
                }
            );

            assert_eq!(
                mi.item.named_attribute("foo").unwrap(),
                ElementAttribute {
                    name: Some("foo"),
                    shorthand_items: &[],
                    value: "bar"
                }
            );

            assert_eq!(
                mi.item.named_attribute("options").unwrap(),
                ElementAttribute {
                    name: Some("options"),
                    shorthand_items: &[],
                    value: "option1,option2,option3"
                }
            );

            let options = mi.item.options();
            let mut options = options.iter();
            assert_eq!(options.next().unwrap(), &"option1");
            assert_eq!(options.next().unwrap(), &"option2");
            assert_eq!(options.next().unwrap(), &"option3");
            assert!(options.next().is_none());

            assert!(mi.item.has_option("option1"));
            assert!(mi.item.has_option("option2"));
            assert!(mi.item.has_option("option3"));
            assert!(!mi.item.has_option("option4"));

            assert_eq!(
                mi.after,
                Span {
                    data: "",
                    line: 1,
                    col: 42,
                    offset: 41
                }
            );
        }

        #[test]
        fn shorthand_option_and_named_attribute_option() {
            let p = Parser::default();

            let mi = crate::attributes::Attrlist::parse(
                crate::Span::new("#foo%sh1%sh2,options=\"na1,na2,na3\""),
                &p,
                AttrlistContext::Inline,
            )
            .unwrap_if_no_warnings();

            assert_eq!(
                mi.item,
                Attrlist {
                    attributes: &[
                        ElementAttribute {
                            name: None,
                            shorthand_items: &["#foo", "%sh1", "%sh2"],
                            value: "#foo%sh1%sh2"
                        },
                        ElementAttribute {
                            name: Some("options"),
                            shorthand_items: &[],
                            value: "na1,na2,na3"
                        },
                    ],
                    anchor: None,
                    source: Span {
                        data: "#foo%sh1%sh2,options=\"na1,na2,na3\"",
                        line: 1,
                        col: 1,
                        offset: 0
                    }
                }
            );

            assert!(mi.item.named_attribute("foo").is_none(),);

            assert_eq!(
                mi.item.named_attribute("options").unwrap(),
                ElementAttribute {
                    name: Some("options"),
                    shorthand_items: &[],
                    value: "na1,na2,na3"
                }
            );

            let options = mi.item.options();
            let mut options = options.iter();
            assert_eq!(options.next().unwrap(), &"sh1");
            assert_eq!(options.next().unwrap(), &"sh2");
            assert_eq!(options.next().unwrap(), &"na1");
            assert_eq!(options.next().unwrap(), &"na2");
            assert_eq!(options.next().unwrap(), &"na3");
            assert!(options.next().is_none(),);

            assert!(mi.item.has_option("sh1"));
            assert!(mi.item.has_option("sh2"));
            assert!(!mi.item.has_option("sh3"));
            assert!(mi.item.has_option("na1"));
            assert!(mi.item.has_option("na2"));
            assert!(mi.item.has_option("na3"));
            assert!(!mi.item.has_option("na4"));

            assert_eq!(
                mi.after,
                Span {
                    data: "",
                    line: 1,
                    col: 35,
                    offset: 34
                }
            );
        }

        #[test]
        fn shorthand_only_first_attribute() {
            let p = Parser::default();

            let mi = crate::attributes::Attrlist::parse(
                crate::Span::new("foo,blah%option"),
                &p,
                AttrlistContext::Inline,
            )
            .unwrap_if_no_warnings();

            assert_eq!(
                mi.item,
                Attrlist {
                    attributes: &[
                        ElementAttribute {
                            name: None,
                            shorthand_items: &["foo"],
                            value: "foo"
                        },
                        ElementAttribute {
                            name: None,
                            shorthand_items: &[],
                            value: "blah%option"
                        },
                    ],
                    anchor: None,
                    source: Span {
                        data: "foo,blah%option",
                        line: 1,
                        col: 1,
                        offset: 0
                    }
                }
            );

            let options = mi.item.options();
            assert_eq!(options.iter().len(), 0);

            assert!(!mi.item.has_option("option"));

            assert_eq!(
                mi.after,
                Span {
                    data: "",
                    line: 1,
                    col: 16,
                    offset: 15
                }
            );
        }
    }

    #[test]
    fn block_style() {
        let p = Parser::default();

        let mi = crate::attributes::Attrlist::parse(
            crate::Span::new("blah#goals"),
            &p,
            AttrlistContext::Inline,
        )
        .unwrap_if_no_warnings();

        let attrlist = mi.item;
        assert_eq!(attrlist.block_style().unwrap(), "blah");
    }

    #[test]
    fn double_comma() {
        let p = Parser::default();

        let maw = crate::attributes::Attrlist::parse(
            crate::Span::new("alt=Sunset,width=300,,height=400"),
            &p,
            AttrlistContext::Inline,
        );

        let mi = maw.item.clone();

        assert_eq!(
            mi.item,
            Attrlist {
                attributes: &[
                    ElementAttribute {
                        name: Some("alt"),
                        shorthand_items: &[],
                        value: "Sunset"
                    },
                    ElementAttribute {
                        name: Some("width"),
                        shorthand_items: &[],
                        value: "300"
                    },
                    ElementAttribute {
                        name: Some("height"),
                        shorthand_items: &[],
                        value: "400"
                    },
                ],
                anchor: None,
                source: Span {
                    data: "alt=Sunset,width=300,,height=400",
                    line: 1,
                    col: 1,
                    offset: 0,
                }
            }
        );

        assert_eq!(
            mi.after,
            Span {
                data: "",
                line: 1,
                col: 33,
                offset: 32,
            }
        );

        assert!(maw.warnings.is_empty());
    }

    #[test]
    fn blank_positional_is_not_reported() {
        // A blank slot is how a later positional attribute is reached. As in
        // Asciidoctor, no form of one draws a warning, and the entries after
        // it keep their positions.
        for (source, position, value) in [
            ("[quote,,Only a citetitle]", 3, "Only a citetitle"),
            ("[verse,,Title]", 3, "Title"),
            ("[source,,linenums]", 3, "linenums"),
            ("[quote,,,x]", 4, "x"),
            ("[,,x]", 3, "x"),
            ("[,ruby]", 2, "ruby"),
            ("[quote,Who,]", 2, "Who"),
        ] {
            let text = format!("{source}\nText.\n");
            let doc = Parser::default().parse(&text);

            assert_eq!(doc.warnings().count(), 0, "{source}");

            let block = doc.child_blocks().next().unwrap();

            assert_eq!(
                block
                    .attrlist()
                    .unwrap()
                    .nth_attribute(position)
                    .unwrap()
                    .value(),
                value,
                "{source}"
            );
        }
    }

    #[test]
    fn applies_attribute_substitution_before_parsing() {
        let p = Parser::default().with_intrinsic_attribute(
            "sunset_dimensions",
            "300,400",
            ModificationContext::Anywhere,
        );

        let mi = crate::attributes::Attrlist::parse(
            crate::Span::new("Sunset,{sunset_dimensions}"),
            &p,
            AttrlistContext::Inline,
        )
        .unwrap_if_no_warnings();

        assert_eq!(
            mi.item,
            Attrlist {
                attributes: &[
                    ElementAttribute {
                        name: None,
                        shorthand_items: &["Sunset"],
                        value: "Sunset"
                    },
                    ElementAttribute {
                        name: None,
                        shorthand_items: &[],
                        value: "300"
                    },
                    ElementAttribute {
                        name: None,
                        shorthand_items: &[],
                        value: "400"
                    }
                ],
                anchor: None,
                source: Span {
                    data: "Sunset,{sunset_dimensions}",
                    line: 1,
                    col: 1,
                    offset: 0
                }
            }
        );

        assert!(mi.item.named_attribute("foo").is_none());
        assert!(mi.item.nth_attribute(0).is_none());
        assert!(mi.item.named_or_positional_attribute("foo", 0).is_none());

        assert!(mi.item.id().is_none());
        assert!(mi.item.roles().is_empty());
        assert_eq!(mi.item.block_style().unwrap(), "Sunset");

        assert_eq!(
            mi.item.nth_attribute(1).unwrap(),
            ElementAttribute {
                name: None,
                shorthand_items: &["Sunset"],
                value: "Sunset"
            }
        );

        assert_eq!(
            mi.item.named_or_positional_attribute("alt", 1).unwrap(),
            ElementAttribute {
                name: None,
                shorthand_items: &["Sunset"],
                value: "Sunset"
            }
        );

        assert_eq!(
            mi.item.nth_attribute(2).unwrap(),
            ElementAttribute {
                name: None,
                shorthand_items: &[],
                value: "300"
            }
        );

        assert_eq!(
            mi.item.named_or_positional_attribute("width", 2).unwrap(),
            ElementAttribute {
                name: None,
                shorthand_items: &[],
                value: "300"
            }
        );

        assert_eq!(
            mi.item.nth_attribute(3).unwrap(),
            ElementAttribute {
                name: None,
                shorthand_items: &[],
                value: "400"
            }
        );

        assert_eq!(
            mi.item.named_or_positional_attribute("height", 3).unwrap(),
            ElementAttribute {
                name: None,
                shorthand_items: &[],
                value: "400"
            }
        );

        assert!(mi.item.nth_attribute(4).is_none());
        assert!(mi.item.named_or_positional_attribute("height", 4).is_none());
        assert!(mi.item.nth_attribute(42).is_none());

        assert_eq!(
            mi.item.span(),
            Span {
                data: "Sunset,{sunset_dimensions}",
                line: 1,
                col: 1,
                offset: 0,
            }
        );

        assert_eq!(
            mi.after,
            Span {
                data: "",
                line: 1,
                col: 27,
                offset: 26,
            }
        );
    }

    #[test]
    fn ignores_unknown_attribute_when_applying_attribution_substitution() {
        let p = Parser::default().with_intrinsic_attribute(
            "sunset_dimensions",
            "300,400",
            ModificationContext::Anywhere,
        );

        let mi = crate::attributes::Attrlist::parse(
            crate::Span::new("Sunset,{not_sunset_dimensions}"),
            &p,
            AttrlistContext::Inline,
        )
        .unwrap_if_no_warnings();

        assert_eq!(
            mi.item,
            Attrlist {
                attributes: &[
                    ElementAttribute {
                        name: None,
                        shorthand_items: &["Sunset"],
                        value: "Sunset"
                    },
                    ElementAttribute {
                        name: None,
                        shorthand_items: &[],
                        value: "{not_sunset_dimensions}"
                    },
                ],
                anchor: None,
                source: Span {
                    data: "Sunset,{not_sunset_dimensions}",
                    line: 1,
                    col: 1,
                    offset: 0
                }
            }
        );

        assert!(mi.item.named_attribute("foo").is_none());
        assert!(mi.item.nth_attribute(0).is_none());
        assert!(mi.item.named_or_positional_attribute("foo", 0).is_none());

        assert!(mi.item.id().is_none());
        assert!(mi.item.roles().is_empty());
        assert_eq!(mi.item.block_style().unwrap(), "Sunset");

        assert_eq!(
            mi.item.nth_attribute(1).unwrap(),
            ElementAttribute {
                name: None,
                shorthand_items: &["Sunset"],
                value: "Sunset"
            }
        );

        assert_eq!(
            mi.item.named_or_positional_attribute("alt", 1).unwrap(),
            ElementAttribute {
                name: None,
                shorthand_items: &["Sunset"],
                value: "Sunset"
            }
        );

        assert_eq!(
            mi.item.nth_attribute(2).unwrap(),
            ElementAttribute {
                name: None,
                shorthand_items: &[],
                value: "{not_sunset_dimensions}"
            }
        );

        assert_eq!(
            mi.item.named_or_positional_attribute("width", 2).unwrap(),
            ElementAttribute {
                name: None,
                shorthand_items: &[],
                value: "{not_sunset_dimensions}"
            }
        );

        assert!(mi.item.nth_attribute(3).is_none());
        assert!(mi.item.named_or_positional_attribute("height", 3).is_none());
        assert!(mi.item.nth_attribute(42).is_none());

        assert_eq!(
            mi.item.span(),
            Span {
                data: "Sunset,{not_sunset_dimensions}",
                line: 1,
                col: 1,
                offset: 0,
            }
        );

        assert_eq!(
            mi.after,
            Span {
                data: "",
                line: 1,
                col: 31,
                offset: 30,
            }
        );
    }

    #[test]
    fn impl_debug() {
        let p = Parser::default();

        let mi = crate::attributes::Attrlist::parse(
            crate::Span::new("Sunset,300,400"),
            &p,
            AttrlistContext::Inline,
        )
        .unwrap_if_no_warnings();

        let attrlist = mi.item;

        assert_eq!(
            format!("{attrlist:#?}"),
            r#"Attrlist {
    attributes: &[
        ElementAttribute {
            name: None,
            value: "Sunset",
            shorthand_item_indices: [
                0,
            ],
        },
        ElementAttribute {
            name: None,
            value: "300",
            shorthand_item_indices: [],
        },
        ElementAttribute {
            name: None,
            value: "400",
            shorthand_item_indices: [],
        },
    ],
    anchor: None,
    source: Span {
        data: "Sunset,300,400",
        line: 1,
        col: 1,
        offset: 0,
    },
}"#
        );
    }
}
