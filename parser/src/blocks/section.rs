use std::{fmt, sync::LazyLock};

use regex::Regex;

use crate::{
    HasSpan, Parser, Span,
    attributes::Attrlist,
    blocks::{
        Block, ChildBlocks, CommonMetadata, ContentModel, IsBlock, IsBlockSealed,
        list_item_marker::to_roman_numeral_upper,
        metadata::{AnchorReftext, BlockMetadata, MetadataContext},
        parse_utils::parse_blocks_until,
    },
    content::{
        Content, SubstitutionGroup, apply_reftext_subs, inline_builder::fold_reference_text,
    },
    document::{Attribute, InterpretedValue, RefType, TocConfig, title_freeze},
    inlines::InlineNode,
    internal::debug::DebugSliceReference,
    parser::{TitleTiming, XrefSignifier},
    span::MatchedItem,
    strings::CowStr,
    warnings::{Warning, WarningKind},
};

/// Sections partition the document into a content hierarchy. A section is an
/// implicit enclosure. Each section begins with a title and ends at the next
/// sibling section, ancestor section, or end of document. Nested section levels
/// must be sequential.
#[derive(Clone, Eq, Hash, PartialEq)]
pub struct SectionBlock<'src> {
    level: usize,
    section_title: Content<'src>,
    blocks: Vec<Block<'src>>,
    source: Span<'src>,
    meta: CommonMetadata<'src>,
    section_type: SectionType,
    section_id: Option<String>,
    section_number: Option<SectionNumber>,
}

impl<'src> SectionBlock<'src> {
    /// Returns a document-order iterator over this section's direct child
    /// blocks.
    ///
    /// For the full subtree, or to search from a [`Block`] or [`Document`], use
    /// [`FindBlocks`](crate::blocks::FindBlocks).
    ///
    /// [`Document`]: crate::Document
    pub fn child_blocks(&self) -> ChildBlocks<'_, 'src> {
        ChildBlocks::from_slice(&self.blocks)
    }

    pub(crate) fn parse(
        metadata: &BlockMetadata<'src>,
        parser: &mut Parser,
        warnings: &mut Vec<Warning<'src>>,
    ) -> Option<MatchedItem<'src, Self>> {
        let discrete = metadata.is_discrete();

        // A section heading is only recognized at the document top level or
        // within another section's body. Inside a delimited block (example,
        // sidebar, open, or quote), a `== …` line is literal content — a
        // paragraph — not a section, so decline here and let the line fall
        // through to `SimpleBlock`. A discrete heading is an ordinary block,
        // not a section, and remains valid in these contexts, so it is
        // not suppressed.
        if !discrete && parser.in_delimited_block {
            return None;
        }

        let source = metadata.block_start.discard_empty_lines();

        // The heading's effective level folds in the running `leveloffset`
        // document attribute. A positive offset (the usual case, from
        // `include::[leveloffset=+1]`) pushes headings down — notably promoting
        // an included file's level-0 document title (`=`) into a real section —
        // while a negative offset pulls them up. A heading whose effective
        // level is below 1 is rejected as an unsupported level-0
        // heading (the warning is raised inside `parse_title_line`).
        let level_and_title = parse_title_line(source, parser.level_offset(), discrete, warnings)?;

        // A section doesn't have a block title: it carries the title over to
        // the block below, which substitutes it (see below).
        if !discrete && let Some(checkpoint) = &metadata.title_checkpoint {
            parser.roll_back_look_ahead(checkpoint.clone());
        }

        // Take a snapshot of `sectids` value before reading child blocks
        // because the value might be altered while parsing.
        let sectids = parser.is_attribute_set("sectids");

        let heading_level = level_and_title.item.0;

        // A level-0 section heading in the document body (a bare `=` that no
        // positive `leveloffset` promoted to a real section) is only valid
        // under `:doctype: book`, where it is a book part. Under any
        // other doctype Asciidoctor logs "level 0 sections can only be
        // used when doctype is book"; raise that warning here, where
        // the doctype is known. The heading is still modeled as a
        // level-0 section either way, so a renderer can emit
        // `<h1 class="sect0">`. A discrete level-0 heading is a floating
        // `<h1>`, not a section, and is exempt.
        if !discrete && heading_level == 0 && !is_book_doctype(parser) {
            warnings.push(Warning::new(
                source.take_normalized_line().item,
                WarningKind::Level0SectionHeadingNotSupported,
            ));
        }

        // The section's style. A discrete heading has none: its `discrete` (or
        // `float`) style marks it as a heading rather than a section.
        let style = if discrete {
            None
        } else {
            metadata
                .attrlist
                .as_ref()
                .and_then(|attrlist| attrlist.block_style())
        };

        // A level-0 section with a style other than `sect0` … `sect9` is moved
        // to level 1, as Asciidoctor's `Parser.initialize_section` does. That
        // is every special section (a `part`, `preface`, `appendix`, …) and,
        // in a book, an `abstract`, which is a chapter. So only an unstyled
        // level-0 section can be a book part, and a level-1 heading after one
        // of these is its sibling, not its child. The warning above reads the
        // heading's own level, which Asciidoctor checks before it makes the
        // section.
        let level = if heading_level == 0 && style.is_some_and(|style| !is_sect_level_style(style))
        {
            1
        } else {
            heading_level
        };

        // An explicit ID supplied *above* the heading (a `[#id]`/`[id=…]` block
        // attribute or a `[[id]]` block anchor) always wins. It also suppresses
        // embedded-anchor processing below, so a `[[id]]` embedded in the title
        // is then left in place and rendered as an ordinary inline anchor.
        //
        // When there are several, the last metadata line wins, as for any
        // block: the metadata parser drops an anchor that a later attribute
        // line's ID replaces, so an anchor still present here came after any
        // attribute-list ID and is read first (see `IsBlock::id`).
        let attr_or_anchor_id = metadata
            .anchor
            .as_ref()
            .map(|anchor| anchor.data())
            .or_else(|| metadata.attrlist.as_ref().and_then(|a| a.id()));

        // AsciiDoc lets a section define its ID via an anchor embedded at the
        // end of the title (`== Title [[id]] ==`, optionally
        // `[[id,reftext]]`). When present (and not already overridden
        // by an explicit ID above), the anchor is consumed to set the
        // section ID and removed from the rendered title, rather than
        // being rendered as an inline anchor.
        let (title_span, embedded_id, embedded_reftext) = if attr_or_anchor_id.is_none() {
            match_embedded_section_anchor(level_and_title.item.1)
        } else {
            (level_and_title.item.1, None, None)
        };

        // Assign the section type. A section with the `appendix` style is an
        // appendix at any level. Otherwise, a section below level 1 inherits
        // the type of the level-1 section it is in.
        let section_type = if discrete {
            SectionType::Discrete
        } else if level == 1 {
            let section_type = if let Some(ref attrlist) = metadata.attrlist
                && let Some(block_style) = attrlist.block_style()
                && block_style == "appendix"
            {
                SectionType::Appendix
            } else {
                SectionType::Normal
            };
            parser.topmost_section_type = section_type;
            section_type
        } else if style == Some("appendix") {
            SectionType::Appendix
        } else {
            parser.topmost_section_type
        };

        // Assign section number BEFORE parsing child blocks so that sections
        // are numbered in document order (parent before children).
        //
        // Appendix sections are lettered (A, B, ...) independently of
        // `sectnums` because their title prefix is governed by the
        // `appendix-caption` attribute (see the "Appendix label"
        // section of the spec). The section that directly carries the
        // `appendix` style, at any level, therefore always
        // advances the appendix counter so it (and the numbering of any
        // subsection) can derive its letter, even when `sectnums` is unset.
        // A level-0 section (a book part) is not numbered through `sectnums`
        // (parts use the separate `partnums` attribute; see `part_numeral`
        // below), so section numbering is restricted to level 1 and deeper.
        //
        // A section with a style other than `sect0` ... `sect9` (or `abstract`
        // in a book, which is a chapter) is a special section, such as a
        // `preface` or `glossary`. A special section is numbered only when
        // it is an appendix or `sectnums` is `all`; a section nested in a
        // special section is numbered only when its parent is. A section
        // that is not numbered does not advance the section counter either.
        let is_special = style.is_some_and(|style| is_special_section_style(style, parser));
        let is_appendix_style = style == Some("appendix");

        let numbering_allowed = if is_special {
            is_appendix_style || sectnums_is_all(parser)
        } else {
            parser.enclosing_special_section_numbered.unwrap_or(true)
        };

        let sectnums_set = parser.is_attribute_set("sectnums");

        // What a subsection of this section inherits: whether it is in a
        // special section and, if so, whether its parent is numbered.
        let special_section_numbered_for_children =
            if is_special || parser.enclosing_special_section_numbered.is_some() {
                Some(numbering_allowed && (is_appendix_style || sectnums_set))
            } else {
                None
            };

        let sectnums_eligible =
            numbering_allowed && sectnums_set && level >= MIN_SECTION_LEVEL as usize && !discrete;

        // Whether the heading shows its number: its level is within the
        // `sectnumlevels` depth, which may be 0 or negative (see
        // `Parser::resolve_sectnumlevels`).
        let sectnums_active = sectnums_eligible
            && i64::try_from(level).is_ok_and(|level| level <= parser.sectnumlevels);

        // How many components this section's number has. Asciidoctor builds a
        // section number from the parent section's number plus the section's
        // own ordinal among its siblings, and stops at a level-1 section or at
        // the document. So an out-of-sequence section that skips heading levels
        // (a `=== …` directly under the document, or a `==== …` directly under
        // a `== …`) gets one component more than its parent, not one per
        // heading level. A level-0 part contributes no component.
        let number_depth = if level <= 1 {
            level
        } else {
            parser.enclosing_section_number.components.len() + 1
        };

        // A cross-reference builds `full`/`short` xrefstyle text from a
        // section's signifier and number, but only when the section has
        // a number *and* no explicit reftext (an explicit reftext is
        // used verbatim instead). An explicit reftext can come from a
        // `reftext` attribute, the second field of a `[[id,reftext]]`
        // block anchor, or the second field of an anchor embedded in
        // the section title.
        let has_explicit_reftext = metadata
            .attrlist
            .as_ref()
            .and_then(|a| a.named_attribute("reftext"))
            .is_some()
            || metadata.anchor_reftext.is_some()
            || embedded_reftext.is_some();

        // A block anchor's reftext can carry attribute references
        // (`[[install,install on {platform-name}]]`). Resolve them against the
        // attributes in effect at the anchor's location — captured here,
        // before the section body is parsed and can itself redefine those
        // attributes — mirroring how the anchor ID and a `reftext=` attribute
        // are already substituted when the attribute list is parsed.
        //
        // The reftext of an anchor embedded in the title (`embedded_reftext`)
        // is *not* resolved: Asciidoctor's `Parser.parse_section_title` takes
        // it straight from the title match and `initialize_section` stores it
        // as typed, so `== Sect [[s1,Anchor {name}]]` is referred to as
        // `Anchor {name}`. Only the reftext substitutions below apply to it.
        let anchor_reftext = metadata.resolve_anchor_reftext(parser);

        // What Asciidoctor calls this section (`Section#sectname`): a
        // cross-reference to it takes its signifier from the
        // `<sectname>-refsig` attribute, and a chapter's or appendix's title is
        // emphasized rather than quoted.
        let sectname = section_name(style, level, parser);

        // A book part is numbered when `partnums` is set, independently of
        // `sectnums`, with a Roman numeral that counts the numbered parts so
        // far, as in Asciidoctor. Only a cross-reference to the part uses the
        // numeral: the part's own `section_number` stays `None`, so its heading
        // is not numbered. Only an unstyled level-0 section in a book is named
        // a part at level 0. One styled `part` is a special section, moved to
        // level 1 above if it was written at level 0, and `partnums` leaves it
        // unnumbered in any doctype.
        let part_numeral =
            (!discrete && sectname == "part" && level == 0 && parser.is_attribute_set("partnums"))
                .then(|| {
                    parser.last_part_number += 1;
                    to_roman_numeral_upper(parser.last_part_number)
                });

        // How the section takes its numeral when `sectnums` numbers it, as in
        // Asciidoctor's `AbstractBlock#assign_numeral`. A chapter counts with
        // the `chapter-number` counter, and so does every other special section
        // at level 1 in a book (which Asciidoctor numbers "like a chapter"),
        // apart from an appendix, which is lettered below. A section styled
        // `part` below level 0 takes the Roman form of its ordinal.
        let numeral_kind =
            if sectname == "chapter" || (is_special && level == 1 && is_book_doctype(parser)) {
                NumeralKind::Chapter
            } else if sectname == "part" {
                NumeralKind::Part
            } else {
                NumeralKind::Ordinal
            };

        // The number a cross-reference shows for this section, if it has one.
        // An appendix has one even when `sectnums` is unset, as below; any
        // other section has one only when it is numbered.
        let (assigned_number, caption, reference_number) = if is_appendix_style && level > 0 {
            // The appendix letter is resolved through the `appendix-number`
            // counter (mirroring Ruby Asciidoctor's `Document#counter
            // 'appendix-number', 'A'`): each appendix advances the counter, so
            // a document-set `appendix-number` value is the letter *before* the
            // first appendix (`:appendix-number: α` letters the appendices β,
            // γ, …).
            //
            // The counter is advanced privately: Asciidoctor restores the
            // header attributes before it converts the body, so a
            // `{appendix-number}` reference in body text does not see the
            // letter.
            let letter = parser.private_counter("appendix-number", Some("A"));

            let caption = appendix_caption(parser, &letter);

            // The number's own component is the appendix's ordinal among the
            // appendices, displayed as the letter. An appendix nested in
            // another section extends that section's number (`1.A`), and does
            // not take an ordinal from its siblings.
            let number = if level == 1 {
                let ordinal = parser.assign_section_ordinal(level);
                SectionNumber::new_appendix().nested(level, ordinal, Some(letter))
            } else {
                parser.skip_section_number(number_depth);
                let ordinal = parser.count_nested_appendix();

                parser
                    .enclosing_section_number
                    .nested_appendix(number_depth, ordinal, letter)
            };

            // An appendix is always lettered, even when `sectnums` is unset, so
            // a cross-reference always shows its letter.
            let reference_number = number.to_string();
            (Some(number), Some(caption), Some(reference_number))
        } else if sectnums_eligible {
            // A section too deep for `sectnumlevels` is numbered all the same,
            // as in Asciidoctor, which numbers every section from `sectnums`
            // alone and leaves `sectnumlevels` to decide only whether its
            // heading shows the number. So it takes its numeral (a sibling
            // after a body entry that raises or unsets the depth counts it),
            // and a cross-reference to it shows its number; only its own
            // `section_number` stays `None`, below.
            //
            // A component contributed by an ancestor that is not numbered (one
            // written before `sectnums` was set) is `0` in the enclosing
            // number, so it is left blank, as in Asciidoctor's `.1.`.
            let number = assign_numeral(numeral_kind, number_depth, parser);
            let reference_number = number.to_string();
            (Some(number), None, Some(reference_number))
        } else {
            if !discrete && number_depth > 0 {
                // A section written while `sectnums` is unset does not consume
                // an ordinal, and its own subsections are numbered from `1`
                // should `sectnums` be set in its body.
                parser.skip_section_number(number_depth);
            }
            (None, None, part_numeral)
        };

        // The number the section's heading shows: an appendix's letter only
        // when `sectnums` is set, like any other section's number.
        let section_number = assigned_number.clone().filter(|_| sectnums_active);

        // The signifier a cross-reference builds its `full` and `short` text
        // from: the `<sectname>-refsig` attribute's value (dropped when that
        // attribute is unset) and the section's number, and whether the title
        // is emphasized. An unnumbered chapter has no number to show, but
        // Asciidoctor still emphasizes its title whatever the `xrefstyle`, so
        // it carries a signifier with an empty label for that alone. A section
        // with an explicit reftext gets none, as the reftext is used verbatim,
        // and neither does a discrete heading, which is not a section.
        let emphasize = matches!(sectname, "chapter" | "appendix");
        let xref_signifier = if discrete || has_explicit_reftext {
            None
        } else if let Some(number) = reference_number {
            let refsig = parser.attribute_value(&format!("{sectname}-refsig"));
            Some(XrefSignifier {
                label: join_signifier(&refsig, &number),
                emphasize,
            })
        } else {
            emphasize.then(|| XrefSignifier {
                label: String::new(),
                emphasize,
            })
        };

        let mut most_recent_level = level;

        // Apply the title's substitutions BEFORE parsing the section body, so
        // that a `footnote:[…]` macro in the title is numbered ahead of any
        // footnotes in the body (document order: the title precedes its body).
        // Substituting before the body also means the title only sees document
        // attributes defined ahead of it, not ones its body sets later.
        //
        // Asciidoctor instead converts headings eagerly and out of document
        // order (to build IDs and cross-reference text), which numbers heading
        // footnotes out of sequence. The crate deliberately diverges toward
        // straightforward document-order numbering; see
        // https://github.com/asciidoc-rs/asciidoc-parser/issues/594.
        //
        // A footnote in the title is a real, document-order footnote, but its
        // marker must not leak into the section's reference text (an xref's
        // link text) or auto-generated ID. The title's tree is what
        // answers that: a footnote is a node, so the heading's own
        // rendering and its footnote-free reference text are two folds
        // of one tree ([`fold_reference_text`]), and "which regions
        // were footnote markers" is a question about node kinds rather
        // than about bytes. Still a single substitution pass, so
        // counters and attribute-expanded footnotes are
        // processed exactly once — which is what the sentinel pair this
        // replaces used to buy.
        //
        // The title registers none of its inline ids: Asciidoctor never scans
        // a section title for an anchor, so `== [[s]]Sec` leaves `s` free for
        // the body. See `SubstitutionGroup::apply_without_ids`. A trailing
        // anchor, taken out of `title_span` above, is the section's own id and
        // is registered below.
        //
        // A heading whose ID is generated from it is converted here and now in
        // Asciidoctor, where the header's `title` attribute is still set. So is
        // one with an explicit ID and a `{` in it, which
        // `Parser.initialize_section` converts to resolve its attribute
        // references in place. One that a table of contents ahead of the body
        // lists is converted before the body too, and any other with the body
        // (see `TitleTiming`).
        let will_auto_generate_id = sectids && attr_or_anchor_id.is_none() && embedded_id.is_none();

        let has_explicit_id = attr_or_anchor_id.is_some() || embedded_id.is_some();

        let title_timing =
            if will_auto_generate_id || (has_explicit_id && title_span.data().contains('{')) {
                TitleTiming::Parse
            } else if !discrete && TocConfig::from_parser(parser).lists_before_body(level) {
                TitleTiming::TableOfContents
            } else {
                TitleTiming::Body
            };

        let mut section_title = Content::from_span(title_span);
        parser.with_title_timing(title_timing, |parser| {
            SubstitutionGroup::Title.apply_without_ids(
                &mut section_title,
                parser,
                metadata.attrlist.as_ref(),
            );
        });

        // Generating an ID (`will_auto_generate_id`, above) is the one
        // parse-time trigger for eagerly converting a title before the whole
        // document — and so the complete catalog — is available, mirroring
        // Asciidoctor's `generate_id` -> `Section#title` path. `manual_id`
        // (below) folds in the same two sources once more, for the branch
        // that actually assigns the id.
        //
        // A title with no embedded cross-reference folds exactly as before:
        // this pass and the ordinary per-content one already agree, since
        // there is nothing left for either to resolve. A title carrying one,
        // when this section is about to auto-generate its own id, is instead
        // resolved *now*, against the catalog as it currently stands —
        // demanding (and permanently freezing) any *earlier* title it depends
        // on, exactly the eager conversion Asciidoctor performs at this same
        // point to build the id string. This section's *own* result is used
        // for that string, as a provisional catalog reference text, and for a
        // later section's demand of this one (below) — never frozen itself;
        // see `title_freeze`'s own "It is the target, never the demander"
        // section. Every other title (an explicit id, or `sectids` disabled)
        // keeps the plain unresolved-fallback fold: nothing forces its
        // conversion this early either way.
        let converted_title = will_auto_generate_id
            .then(|| title_freeze::resolve_now(&section_title, parser))
            .flatten();

        let title_reftext = match &converted_title {
            Some((resolution, _)) => resolution.rendered.clone(),
            None => fold_reference_text(
                section_title.inlines(),
                &*parser.renderer,
                &parser.render_context(),
            ),
        };

        // Generate and register the section's ID BEFORE parsing the section
        // body, as Asciidoctor does in `Parser.initialize_section`, so that
        // IDs are assigned in document order (parent before children): a
        // subsection that repeats its parent's title gets the `_2` suffix, an
        // explicit ID repeated on a subsection is the subsection's duplicate,
        // and `idprefix`/`idseparator` entries in the body apply only to
        // later sections.
        let proposed_base_id = generate_section_id(&title_reftext, parser);

        // An explicit ID above the heading wins; otherwise an anchor embedded
        // in the title supplies the ID.
        let manual_id = attr_or_anchor_id.or(embedded_id);

        // Reftext precedence: an embedded-anchor reftext, then an explicit
        // `reftext` attribute or `[[id,reftext]]` block-anchor reftext,
        // whichever of those two metadata lines comes last (the block
        // anchor's with its attribute references already resolved above), then
        // the section title. The embedded anchor comes first because
        // Asciidoctor's `Parser.initialize_section` overwrites the `reftext`
        // attribute with the reftext parsed from the title. It is only parsed
        // when no ID was given above the heading, so in practice it competes
        // with the attribute alone. The other two are chosen as in
        // `Block::block_reftext`. An explicit reftext takes the reftext
        // substitutions as it does there (see `apply_reftext_subs`); the
        // title's reference text is already substituted. A warning those
        // substitutions raise is reported at the section's metadata and
        // heading, as a duplicate ID is below.
        let heading_source = metadata.source.trim_remainder(level_and_title.after);

        let reftext: CowStr<'_> = embedded_reftext
            .map(|span| span.data())
            .or_else(|| {
                AnchorReftext::last_explicit(
                    metadata
                        .attrlist
                        .as_ref()
                        .and_then(|a| a.named_attribute("reftext").map(|a| a.value())),
                    anchor_reftext.as_ref(),
                )
            })
            .map_or_else(
                || CowStr::from(title_reftext.as_str()),
                |explicit| CowStr::from(apply_reftext_subs(explicit, heading_source, parser)),
            );

        // Whether a `manual_id` above was actually registered to *this*
        // section — `false` when `register_ref` rejected it as a duplicate,
        // in which case the id belongs to whichever section claimed it
        // first, not this one. `effective_id` below reads this rather than
        // assuming `manual_id`'s mere presence means ownership.
        let mut manual_id_registered = false;

        // Whether this section auto-generates its own id — reused below to
        // compute `effective_id`, since which branch actually ran is exactly
        // what decides whether `section_id` (set unconditionally from
        // `embedded_id` in the `else` branch, duplicate or not — see that
        // branch's own comment) is safe to treat as this section's own.
        let is_auto_generated_id = sectids && manual_id.is_none();

        let section_id = if is_auto_generated_id {
            let id = parser.generate_and_register_unique_id(
                &proposed_base_id,
                Some(&reftext),
                RefType::Section,
            );
            if let Some(signifier) = xref_signifier {
                parser.set_ref_signifier(&id, signifier);
            }
            Some(id)
        } else {
            if let Some(manual_id) = manual_id {
                match parser.register_ref(manual_id, Some(&reftext), RefType::Section) {
                    Ok(()) => {
                        manual_id_registered = true;
                        if let Some(signifier) = xref_signifier {
                            parser.set_ref_signifier(manual_id, signifier);
                        }
                    }
                    Err(_duplicate_error) => {
                        warnings.push(Warning::new(
                            heading_source,
                            WarningKind::DuplicateId {
                                id: manual_id.to_string(),
                            },
                        ));
                    }
                }
            }

            // An ID drawn from an anchor embedded in the title has no `anchor`
            // span or attrlist entry for `id()` to read it back from, so record
            // it here (unlike an ID supplied above the heading, which `id()`
            // sources directly from the anchor/attrlist).
            embedded_id.map(str::to_string)
        };

        // The section's effective id: `section_id` (the field, and the local
        // variable of the same name above) only ever holds an id drawn from
        // an *embedded* title anchor — everything else `id()`/`reference_id()`
        // read directly from `attrlist`/`anchor` instead (see
        // `reference_id`'s own docs) — so an id supplied *above* the heading
        // falls back to `manual_id` here, but only when this section actually
        // won that id: a rejected duplicate must not be treated as this
        // section's own, or `title_freeze::register_recomputable_title` below
        // would replace the legitimate owner's snapshot with this section's.
        //
        // `section_id` itself cannot answer that for the *embedded*-anchor
        // case: `id()`/`reference_id()` deliberately reads it back
        // unconditionally, duplicate or not (see the `else` branch above),
        // the same way `attrlist.id()` reflects a duplicate *attribute* id
        // regardless of registration. Reusing it here would let exactly the
        // same rejected duplicate back in, just from the other source — so
        // this reads `is_auto_generated_id` instead, to know which branch
        // actually ran, rather than trying to infer ownership from its result.
        let effective_id = if is_auto_generated_id {
            section_id.clone()
        } else {
            manual_id_registered
                .then(|| manual_id.map(str::to_string))
                .flatten()
        };

        // The outermost document's first section lends its title to a document
        // that has none. A section starts before any section inside it, so the
        // first to get here is a child of the document itself.
        let is_first_section = !discrete
            && parser.nested_document_depth == 0
            && !parser.title_freeze_state().has_first_section();

        if is_first_section {
            let first_title = title_freeze::RecomputableTitle::new(&section_title, parser);

            parser
                .title_freeze_state_mut()
                .set_first_section(title_freeze::FirstSection {
                    id: effective_id.clone(),
                    text: section_title.rendered_owned(),
                    title: first_title,
                    converted: converted_title.clone(),
                    complete: false,
                });
        }

        // A section without an explicit reftext is a *recomputable*
        // cross-reference target: another (later) section's own
        // auto-generated id may still need to demand this one's reference
        // text — either freezing it right away (`title_freeze::resolve_now`
        // above already did exactly that for a demand originating *here*,
        // against whatever earlier titles *this* section's own title
        // references) or, lacking any demand at all, once the whole
        // document's catalog is known, in the ordinary document-order pass
        // (`document::title_refs`). A later demand gets this section's own
        // eager conversion above, when there was one (which never freezes
        // *itself*; see `title_freeze`'s own docs), and otherwise needs its
        // deferred cross-references on hand, so one or the other is
        // registered under the id just determined. See
        // `document::title_freeze` (issue #1110).
        //
        // The same three facts — this section won `id`, nothing shadows its
        // title as the reference text, and that title defers a
        // cross-reference — are what make a reference to `id` show the
        // heading as the post-parse pass resolves it, so they are recorded in
        // the catalog too, keyed by the heading's source. That the heading was
        // converted for its ID holds whatever its reference text is.
        if converted_title.is_some()
            && let Some(id) = effective_id.as_deref()
        {
            parser.set_ref_title_converted(id, title_span);
        }

        if !has_explicit_reftext
            && let Some(id) = effective_id.as_deref()
            && section_title.deferred_parts().is_some()
        {
            parser.set_ref_title_reftext(id, title_span);

            if let Some((resolution, freezable)) = converted_title {
                title_freeze::register_converted_title(parser, id, resolution, freezable);
            } else {
                title_freeze::register_recomputable_title(parser, id, &section_title);
            }
        }

        // A section carrying the `bibliography` style implicitly adds that
        // style to each top-level unordered list in its body (see the
        // "Bibliography section syntax" section of the spec). Record
        // that we are parsing such a section's body so
        // `ListBlock::parse` can detect it, and restore the
        // previous value afterward so the style does not leak into sibling
        // sections (or, via a non-bibliography subsection, into its children).
        let is_bibliography_section = !discrete
            && metadata
                .attrlist
                .as_ref()
                .and_then(|attrlist| attrlist.block_style())
                == Some("bibliography");

        let previously_in_bibliography_section = parser.parsing_bibliography_section_body;
        parser.parsing_bibliography_section_body = is_bibliography_section;

        let previous_special_section_numbered = parser.enclosing_special_section_numbered;
        let previous_section_number = parser.enclosing_section_number.clone();
        if !discrete {
            parser.enclosing_special_section_numbered = special_section_numbered_for_children;

            // The number this section's subsections extend: its own, which an
            // appendix has even when `sectnums` is unset, and a section too
            // deep for `sectnumlevels` has though its heading does not show it
            // (so a subsection numbered after a body entry raises the depth
            // reads `1.1.1`, not `1..1`). Otherwise it is the parent's number
            // with a blank component for this section, so a subsection
            // numbered once `sectnums` is set in this section's body reads
            // `.1`, as in Asciidoctor. A level-0 part contributes no component.
            parser.enclosing_section_number = if number_depth == 0 {
                SectionNumber::default()
            } else if let Some(number) = assigned_number {
                number
            } else {
                previous_section_number.nested(number_depth, 0, None)
            };
        }

        // A special section that does not support nested sections (a
        // `glossary`, `bibliography`, `colophon`, `dedication`, or
        // `index` section) logs an error for each subsection found
        // directly within it. Only a level-1 section carries a
        // special-section style, and a discrete heading is not
        // part of the section hierarchy, so the check is limited accordingly.
        // The offending subsections are detected below, once the body is
        // parsed.
        let no_subsection_style = if !discrete && level == 1 {
            metadata
                .attrlist
                .as_ref()
                .and_then(|attrlist| attrlist.block_style())
                .filter(|style| special_section_forbids_subsections(style))
        } else {
            None
        };

        // A block title above a section heading does not become the section's
        // title; it is carried over to the first block inside the section
        // (matching Asciidoctor). Stash it on the parser: the next block parsed
        // claims it — usually the section's first child, or (when the section
        // body is empty) the sibling section that follows, which re-stashes it
        // for its own first block. A discrete heading is an ordinary block, not
        // a section, so it keeps its title. See `Block::parse_internal` for the
        // claiming side.
        if !discrete && let Some(title) = metadata.title_to_carry() {
            parser.pending_block_title = Some(title);
        }

        let mut maw_blocks = parse_blocks_until(
            level_and_title.after,
            |i, parser| {
                discrete
                    || peer_or_ancestor_section(*i, level, &mut most_recent_level, warnings, parser)
            },
            parser,
        );

        parser.parsing_bibliography_section_body = previously_in_bibliography_section;
        parser.enclosing_special_section_numbered = previous_special_section_numbered;
        parser.enclosing_section_number = previous_section_number;

        let blocks = maw_blocks.item;
        let source = metadata.source.trim_remainder(blocks.after);

        // Emit an error for each subsection found directly inside a special
        // section that does not support nested sections. The error points at
        // the offending subsection's heading line, mirroring
        // Asciidoctor's `<sectname> sections do not support nested
        // sections` diagnostic. The subsection's title source is used
        // rather than its whole span, whose first line is any block
        // metadata (an anchor, attribute list, or block title) that
        // precedes the heading.
        if let Some(style) = no_subsection_style {
            for block in &blocks.item {
                if let Block::Section(subsection) = block
                    && subsection.section_type() != SectionType::Discrete
                {
                    warnings.push(Warning::new(
                        subsection
                            .section_title_source()
                            .take_normalized_line()
                            .item,
                        WarningKind::SpecialSectionCannotHaveNestedSections {
                            style: style.to_string(),
                        },
                    ));
                }
            }
        }

        if is_first_section {
            parser.title_freeze_state_mut().complete_first_section();
        }

        // Restore "normal" top-level section type if exiting a level 1
        // appendix.
        if level == 1 && !discrete {
            parser.topmost_section_type = SectionType::Normal;
        }

        warnings.append(&mut maw_blocks.warnings);

        Some(MatchedItem {
            item: Self {
                level,
                section_title,
                blocks: blocks.item,
                source: source.trim_trailing_whitespace(),

                // A non-discrete section never keeps a block title; it was
                // stashed above for the next block parsed to claim.
                meta: if discrete {
                    CommonMetadata::from_metadata(metadata)
                } else {
                    CommonMetadata::new(
                        None,
                        None,
                        metadata.anchor,
                        metadata.anchor_reftext,
                        metadata.attrlist.clone(),
                    )
                }
                .with_caption(caption, None),
                section_type,
                section_id,
                section_number,
            },
            after: blocks.after,
        })
    }

    /// Return the section's level.
    ///
    /// The section title must be prefixed with a section marker, which
    /// indicates the section level. The number of equal signs in the marker
    /// represents the section level using a 0-based index (e.g., two equal
    /// signs represents level 1). A section marker can range from two to six
    /// equal signs and must be followed by a space.
    ///
    /// This function will return an integer between 1 and 5 for an ordinary
    /// section. It returns 0 for a level-0 (`=`) heading modeled as a `sect0`
    /// section — a body document title / book part — and for a level-0 (`=`)
    /// `discrete` (floating) heading rendered as an `<h1>` floating title.
    pub fn level(&self) -> usize {
        self.level
    }

    /// Return a [`Span`] containing the section title source.
    pub fn section_title_source(&self) -> Span<'src> {
        self.section_title.original()
    }

    /// Return the processed section title after substitutions have been
    /// applied.
    ///
    /// This is the output of the parser's inline renderer (HTML by default;
    /// see
    /// [`Parser::with_inline_renderer`](crate::Parser::with_inline_renderer)).
    pub fn section_title(&self) -> &str {
        self.section_title.rendered()
    }

    /// Return the type of this section (normal or appendix).
    pub fn section_type(&self) -> SectionType {
        self.section_type
    }

    /// Accessor intended to be used for testing only. Use the `id()` accessor
    /// in the `IsBlock` trait to retrieve the effective ID for this block,
    /// which considers both auto-generated IDs and manually-set IDs.
    #[cfg(test)]
    pub(crate) fn section_id(&self) -> Option<&str> {
        self.section_id.as_deref()
    }

    /// Return the section number assigned to this section, if any.
    ///
    /// Sections are numbered only while `sectnums` is set. A special section
    /// (one with a style such as `preface` or `glossary`) and the sections
    /// nested in it are numbered only when `sectnums` is `all`; an appendix
    /// is always lettered.
    pub fn section_number(&self) -> Option<&SectionNumber> {
        self.section_number.as_ref()
    }

    /// Returns the section title's inline tree — the tree the document-order
    /// title pass folds to render this heading, and which that pass then
    /// mirrors its resolved destinations into.
    pub fn section_title_inlines(&self) -> &[InlineNode<'src>] {
        self.section_title.inlines()
    }

    /// Returns the section title's [`Content`] itself, for the document-order
    /// title pass (`document::title_refs`), which reads the deferred
    /// cross-references it carries.
    pub(crate) fn section_title_content(&self) -> &Content<'src> {
        &self.section_title
    }

    /// Returns the section title's [`Content`] as a mutable reference, for
    /// installing the title as the document-order title pass resolved it.
    pub(crate) fn section_title_content_mut(&mut self) -> &mut Content<'src> {
        &mut self.section_title
    }

    /// Returns the section's `.Title` decoration as a mutable [`Content`], if
    /// it has one — a **discrete heading** keeps its own (see
    /// [`parse`](Self::parse)'s carried-title hop, which every non-discrete
    /// section takes instead).
    ///
    /// The same narrow seam every other titled block exposes, and for the same
    /// caller: the document-order title resolution pass
    /// (`document::title_refs`), which installs the re-rendered title after
    /// resolving any cross-references embedded in it. Distinct from the
    /// section *heading*, which that pass reaches through
    /// [`section_title_content`](Self::section_title_content).
    pub(crate) fn title_content_mut(&mut self) -> Option<&mut Content<'src>> {
        self.meta.title_mut()
    }

    /// Returns the ID under which this section is registered in the catalog, if
    /// any, as an owned string.
    ///
    /// This is [`IsBlock::id`] (attribute-list ID, then explicit anchor, then
    /// the auto-generated section ID) copied out, so the document-order title
    /// resolution pass can key titles by ID while walking `&mut` blocks.
    pub(crate) fn reference_id(&self) -> Option<String> {
        // The same precedence as `attr_or_anchor_id` in `SectionBlock::parse`.
        self.meta
            .anchor()
            .map(|a| a.data().to_string())
            .or_else(|| {
                self.meta
                    .attrlist()
                    .and_then(|attrlist| attrlist.id())
                    .map(str::to_string)
            })
            .or_else(|| self.section_id.clone())
    }
}

/// Builds the title prefix (caption) for a section with the `appendix` style.
///
/// The prefix combines the `appendix-caption` label (which defaults to
/// "`Appendix`"), the appendix letter (A, B, ...), and a separator. When
/// `appendix-caption` is set, the prefix is `"<label> <letter>: "`; when it is
/// unset, the label is dropped, leaving `"<letter>. "`. This mirrors Ruby
/// Asciidoctor.
///
/// An empty label is deliberately read as an unset one. Asciidoctor keeps the
/// rest of the prefix, which leaves a stray space in front of it (`" A: "`).
fn appendix_caption(parser: &Parser, letter: &str) -> String {
    match &*parser.attribute_value("appendix-caption") {
        InterpretedValue::Value(label) if !label.is_empty() => format!("{label} {letter}: "),
        _ => format!("{letter}. "),
    }
}

/// Combines a reference signifier with a reference number for the
/// `full`/`short` xrefstyle label. When the signifier is set the label is
/// `"<signifier> <number>"` (e.g. `"Section 2.3"`); when it is unset — as after
/// `:!section-refsig:` — the signifier is dropped and only the number remains.
///
/// A signifier that is set but empty (`:section-refsig:`) is still set, so the
/// label keeps the separating space (`" 2.3"`), as in Asciidoctor.
fn join_signifier(signifier: &InterpretedValue, number: &str) -> String {
    if signifier.is_set() {
        format!("{} {number}", signifier.as_str().unwrap_or_default())
    } else {
        number.to_string()
    }
}

/// Returns what Asciidoctor calls a non-discrete section with the given style
/// and level (`Section#sectname`), the name that picks the `<sectname>-refsig`
/// attribute a cross-reference takes its signifier from.
///
/// In a book, an unstyled section is a `part` at level 0, a `chapter` at level
/// 1 and a `section` below that; a section styled `abstract` is a `chapter`
/// too. A section styled `sect0` … `sect9` is a `section` in any doctype, and
/// an `appendix` is an `appendix`. Any other style marks a special section
/// (such as a `preface`, or an `abstract` outside a book), which is named after
/// its style in every doctype; as there is no `preface-refsig` by default, a
/// numbered one (under `sectnums: all`) shows its number with no signifier.
///
/// Outside a book every unstyled section is a `section`.
fn section_name<'a>(style: Option<&'a str>, level: usize, parser: &Parser) -> &'a str {
    let book = is_book_doctype(parser);

    match style {
        Some("abstract") if book => "chapter",
        Some("appendix") => "appendix",
        Some(style) if is_special_section_style(style, parser) => style,
        Some(_) => "section",
        None if book && level == 0 => "part",
        None if book && level == 1 => "chapter",
        None => "section",
    }
}

/// Returns `true` when a section with the given style is a special section
/// (such as a `preface`, `glossary`, or `appendix`), matching Asciidoctor's
/// rule: any style other than `sect0` ... `sect9`, except `abstract` in a book,
/// where it marks a chapter.
fn is_special_section_style(style: &str, parser: &Parser) -> bool {
    !is_sect_level_style(style) && !(style == "abstract" && is_book_doctype(parser))
}

/// Returns `true` for a style that only names a section level, `sect0` …
/// `sect9`.
fn is_sect_level_style(style: &str) -> bool {
    style
        .strip_prefix("sect")
        .is_some_and(|n| n.len() == 1 && n.bytes().all(|b| b.is_ascii_digit()))
}

/// How a numbered section takes its numeral, the last component of its number,
/// as in Asciidoctor's `AbstractBlock#assign_numeral`.
#[derive(Clone, Copy)]
enum NumeralKind {
    /// The next value of the `chapter-number` counter. A chapter does not
    /// advance its siblings' ordinal, so a section after it is numbered as
    /// though the chapter were not there.
    Chapter,

    /// The Roman form of the section's ordinal among its siblings.
    Part,

    /// The section's ordinal among its siblings.
    Ordinal,
}

/// Assigns the numeral of a numbered section whose number has `depth`
/// components, advancing the ordinal or counter it comes from, and returns the
/// section's number: the number its parent's subsections extend (see
/// [`Parser::enclosing_section_number`]), followed by that numeral.
fn assign_numeral(kind: NumeralKind, depth: usize, parser: &mut Parser) -> SectionNumber {
    let (value, numeral) = match kind {
        NumeralKind::Chapter => {
            // The ordinal stays where the previous sibling left it, and the
            // chapter's own subsections are numbered from `1`.
            parser.skip_section_number(depth);

            // The counter is advanced privately, as `appendix-number` is (see
            // `SectionBlock::parse`): a `{chapter-number}` reference in body
            // text does not see it. A value that is not a whole number (the
            // next after `:chapter-number: a` is `b`) is shown as it is.
            let numeral = parser.private_counter("chapter-number", Some("1"));
            let value = numeral.parse().unwrap_or(0);
            let shown_as_value = value > 0 && value.to_string() == numeral;
            (value, (!shown_as_value).then_some(numeral))
        }
        NumeralKind::Part => {
            let ordinal = parser.assign_section_ordinal(depth);
            let roman = to_roman_numeral_upper(u32::try_from(ordinal).unwrap_or(u32::MAX));
            (ordinal, Some(roman))
        }
        NumeralKind::Ordinal => (parser.assign_section_ordinal(depth), None),
    };

    parser
        .enclosing_section_number
        .nested(depth, value, numeral)
}

/// Returns `true` when `sectnums` is `all`, which numbers special sections as
/// well as ordinary ones. A bare `:sectnums:` (an empty value) does not.
fn sectnums_is_all(parser: &Parser) -> bool {
    matches!(
        &*parser.attribute_value("sectnums"),
        InterpretedValue::Value(v) if v == "all"
    )
}

/// Returns `true` when the active `doctype` is `book`, the only doctype under
/// which a level-0 section heading (a book part) is valid.
fn is_book_doctype(parser: &Parser) -> bool {
    matches!(
        &*parser.attribute_value("doctype"),
        InterpretedValue::Value(v) if v == "book"
    )
}

impl<'src> IsBlockSealed<'src> for SectionBlock<'src> {}

impl<'src> SectionBlock<'src> {
    pub(crate) fn child_blocks_mut(&mut self) -> &mut [Block<'src>] {
        &mut self.blocks
    }
}

impl<'src> IsBlock<'src> for SectionBlock<'src> {
    fn content_model(&self) -> ContentModel {
        ContentModel::Compound
    }

    // `content_mut` keeps the default `None`: the section's own resolvable
    // content is its heading, which is resolved by the document-order title
    // pass (see `document::title_refs`) rather than the per-content pass —
    // that pass coordinates cross-references *between* titles (forward and
    // circular), which per-content resolution cannot see.

    fn raw_context(&self) -> CowStr<'src> {
        // A discrete (floating) heading is modeled by Asciidoctor as a block
        // with the `floating_title` context rather than a section, so a
        // consumer that switches on block context can tell it apart from an
        // ordinary section — for instance, to exclude it from the table of
        // contents or to pick a converter method.
        if self.section_type == SectionType::Discrete {
            "floating_title".into()
        } else {
            "section".into()
        }
    }

    fn resolved_context<'a>(&'a self) -> CowStr<'a>
    where
        'src: 'a,
    {
        // A block style never replaces a section's context. Asciidoctor keeps
        // the `section` context whatever style sits above the heading, so
        // `[verse]` or `[sidebar]` above `== Title` is still a section (the
        // style is kept as the declared style).
        self.raw_context()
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

    fn anchor(&self) -> Option<Span<'src>> {
        self.meta.anchor()
    }

    fn anchor_reftext(&self) -> Option<Span<'src>> {
        self.meta.anchor_reftext()
    }

    fn attrlist(&self) -> Option<&Attrlist<'src>> {
        self.meta.attrlist()
    }

    fn caption(&self) -> Option<&str> {
        self.meta.caption()
    }

    fn id<'a>(&'a self) -> Option<&'a str>
    where
        'src: 'a,
    {
        // An explicit ID above the heading wins, the last metadata line's when
        // there are several — the precedence used when the section registers
        // itself in the catalog (see `attr_or_anchor_id` in
        // `SectionBlock::parse`), so this accessor reports the same ID the
        // section is cross-referenced under.
        self.anchor()
            .map(|a| a.data())
            .or_else(|| self.attrlist().and_then(|attrlist| attrlist.id()))
            // Fall back to auto-generated ID if no explicit ID is set.
            .or(self.section_id.as_deref())
    }
}

impl<'src> HasSpan<'src> for SectionBlock<'src> {
    fn span(&self) -> Span<'src> {
        self.source
    }
}

impl std::fmt::Debug for SectionBlock<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SectionBlock")
            .field("level", &self.level)
            .field("section_title", &self.section_title)
            .field("blocks", &DebugSliceReference(&self.blocks))
            .field("source", &self.source)
            .field("title_source", &self.meta.title_source())
            .field("title", &self.meta.title())
            .field("anchor", &self.meta.anchor())
            .field("anchor_reftext", &self.meta.anchor_reftext())
            .field("attrlist", &self.meta.attrlist())
            .field("section_type", &self.section_type)
            .field("section_id", &self.section_id)
            .field("caption", &self.meta.caption())
            .field("section_number", &self.section_number)
            .finish()
    }
}

/// The lowest and highest levels a section heading may occupy. A syntactic
/// heading level (0 for `=`, up to 5 for `======`) shifted by `leveloffset`
/// must land within this inclusive range; a result outside it is clamped.
const MIN_SECTION_LEVEL: i32 = 1;
const MAX_SECTION_LEVEL: i32 = 5;

/// Strips an optional symmetric ATX title close from `title`: a trailing run of
/// `marker` exactly `count` long, preceded by whitespace (e.g. the ` ==` in
/// `== Title ==`). A run that does not match the opening marker (`== Title
/// ===`) or is not preceded by whitespace (`== Title==`) is left intact, and a
/// title consisting only of the close is left intact. Mirrors the trailing
/// `(?: +\1)?` group of Asciidoctor's section-title regex.
pub(crate) fn strip_symmetric_title_close(title: Span<'_>, marker: char, count: usize) -> Span<'_> {
    // The close must be separated from the title by an ASCII blank (space or
    // tab), matching Asciidoctor's `CG_BLANK` (`[ \t]`) — not arbitrary Unicode
    // whitespace, so e.g. `== Title<NBSP>==` keeps its `==` as title text.
    const BLANK: [char; 2] = [' ', '\t'];
    let close = marker.to_string().repeat(count);
    match title.data().strip_suffix(&close) {
        Some(without_close)
            if without_close.ends_with(BLANK)
                && !without_close.trim_end_matches(BLANK).is_empty() =>
        {
            title.slice_to(..without_close.trim_end_matches(BLANK).len())
        }
        _ => title,
    }
}

/// Matches an anchor embedded at the end of a section title (after the
/// symmetric ATX close has already been stripped): the title text, optional
/// escape, the anchor ID, and an optional reftext.
///
/// Mirrors Asciidoctor's `InlineSectionAnchorRx`. The anchor must be separated
/// from the title by at least one blank; the ID follows the usual name rules
/// (leading letter/`_`/`:`, then letters/digits/`_`/`-`/`:`/`.`); an optional
/// reftext after the first comma may itself contain commas.
#[allow(clippy::unwrap_used)]
static EMBEDDED_SECTION_ANCHOR: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?x)
        ^(.*?)                                                # (1) title text before the anchor
        [\ \t]+                                               # blank(s) separating title from anchor
        (\\)?                                                 # (2) optional escape backslash
        \[\[
          ( [\p{Alphabetic}_:] [\p{Alphabetic}\p{Nd}_\-:.]* )  # (3) anchor id
          (?: , [\ \t]* (\S.*) )?                             # (4) optional reftext (may contain commas)
        \]\]
        $",
    )
    .unwrap()
});

/// Detects and consumes an anchor embedded at the end of a section `title`
/// (`Title [[id]]` or `Title [[id,reftext]]`), returning the title span with
/// the anchor removed, the anchor ID, and the reftext (each `None` when
/// absent).
///
/// The `title` span must already have had any symmetric ATX close stripped. An
/// *escaped* anchor (`Title \[[id]]`) is intentionally left intact — the ID is
/// not adopted and the title is returned unchanged so the inline-anchor
/// substitution can unescape it — mirroring Ruby Asciidoctor.
pub(crate) fn match_embedded_section_anchor<'src>(
    title: Span<'src>,
) -> (Span<'src>, Option<&'src str>, Option<Span<'src>>) {
    // A quick reject avoids running the regex on the common no-anchor title.
    if !title.data().ends_with("]]") {
        return (title, None, None);
    }

    let Some(caps) = EMBEDDED_SECTION_ANCHOR.captures(title.data()) else {
        return (title, None, None);
    };

    // An escaped anchor is not adopted as the section ID.
    if caps.get(2).is_some() {
        return (title, None, None);
    }

    let title_text = caps.get(1).map_or("", |m| m.as_str());
    let id = caps.get(3).map(|m| m.as_str());

    // Trailing whitespace is trimmed from the reftext, matching the
    // inline-anchor substitution's handling of a shorthand
    // `[[id,reftext]]`. The reftext is returned as a source span (rather
    // than a `&str`) so its attribute references can be resolved against
    // the document source at the caller.
    let reftext = caps
        .get(4)
        .map(|m| title.slice(m.start()..m.end()).trim_trailing_whitespace());

    (title.slice_to(..title_text.len()), id, reftext)
}

/// Parses a section title line, returning the section's *effective* level
/// (with `offset`, the running `leveloffset`, already applied) and the span of
/// the title text.
///
/// The syntactic level is 0-based: a bare `=` is 0, `==` is 1, up to `======`
/// at 5. `offset` shifts it to the effective level, which is then constrained
/// to a supported range:
///
/// * A bare `=` (syntactic level 0) that no positive offset lifts to level 1 or
///   beyond is modeled as a level-0 section (Asciidoctor's `sect0`): a body
///   document title / book part. The caller ([`SectionBlock::parse`]) raises
///   [`WarningKind::Level0SectionHeadingNotSupported`] for it under any doctype
///   other than `book`. A `discrete` heading may likewise occupy level 0 (an
///   `<h1>` floating title).
/// * Any other heading whose effective level falls outside the
///   [`MIN_SECTION_LEVEL`]..=[`MAX_SECTION_LEVEL`] range is clamped to the
///   nearest valid level and a warning is recorded. The lower bound is
///   [`MIN_SECTION_LEVEL`], or 0 for a `discrete` heading or a bare `=`.
fn parse_title_line<'src>(
    source: Span<'src>,
    offset: i32,
    discrete: bool,
    warnings: &mut Vec<Warning<'src>>,
) -> Option<MatchedItem<'src, (usize, Span<'src>)>> {
    let mi = source.take_non_empty_line()?;
    let mut line = mi.item;

    let mut count = 0;

    let marker_char = if line.starts_with('=') { '=' } else { '#' };

    if marker_char == '=' {
        while let Some(mi) = line.take_prefix("=") {
            count += 1;
            line = mi.after;
        }
    } else {
        while let Some(mi) = line.take_prefix("#") {
            count += 1;
            line = mi.after;
        }
    }

    if count == 0 {
        return None;
    }

    if count > 6 {
        warnings.push(Warning::new(
            source.take_normalized_line().item,
            WarningKind::SectionHeadingLevelExceedsMaximum { level: count - 1 },
        ));

        return None;
    }

    // Fold in the running `leveloffset`. `saturating_add` keeps a hostile
    // offset (e.g. an absolute `:leveloffset:` near `i32::MAX`) from
    // overflowing — a panic in debug builds and a wrap in release builds — the
    // syntactic level itself is at most 5.
    let syntactic_level = (count - 1) as i32;
    let effective_level = syntactic_level.saturating_add(offset);

    // The marker must be followed by whitespace to be a section title at all;
    // validate that before clamping the level so a non-title line such as
    // `==x` (or a bare `=blah`) is declined quietly, falling through to a
    // paragraph without a spurious warning.
    let title = line.take_required_whitespace()?;

    let title_span = strip_symmetric_title_close(title.after, marker_char, count);

    // A bare `=` (syntactic level 0) that no positive offset lifts to level 1
    // or beyond is a document title appearing in the body. Rather than the
    // document title (the single-document-title rule forbids a second one),
    // it models a level-0 section — Asciidoctor's `sect0`, rendered as `<h1
    // class="sect0">`, a book part under `:doctype: book`. It is carried
    // through with level 0 so the block model can represent it;
    // `SectionBlock::parse` raises
    // [`WarningKind::Level0SectionHeadingNotSupported`] for it under any
    // doctype other than `book`, where it knows the doctype.
    //
    // A `discrete`/`float` heading is likewise valid at level 0: it renders as
    // a floating `<h1>` rather than the document title.
    //
    // A real section heading whose offset-adjusted level lands outside the
    // supported range is clamped into range and reported, rather than producing
    // an out-of-range (or, under a hostile offset, absurd) level. The lower
    // bound is [`MIN_SECTION_LEVEL`] normally, but 0 for a `discrete` heading
    // or a bare `=` (syntactic level 0), each of which may legitimately
    // occupy level 0.
    let min_level = if discrete || syntactic_level == 0 {
        0
    } else {
        MIN_SECTION_LEVEL
    };

    // A bare `=` (syntactic level 0) whose effective level a negative offset
    // pushes below 0 still floors at level 0 — the level-0 case — rather than
    // being reported as an out-of-range clamp. Its diagnostic is the
    // doctype-gated [`WarningKind::Level0SectionHeadingNotSupported`] that
    // `SectionBlock::parse` raises, so no clamp warning is added for it here.
    let is_level_0_heading = syntactic_level == 0 && !discrete;

    let level = if effective_level < min_level {
        if !is_level_0_heading {
            warnings.push(Warning::new(
                source.take_normalized_line().item,
                WarningKind::SectionHeadingLevelOutOfRange {
                    level: effective_level,
                    clamped: min_level as usize,
                },
            ));
        }

        min_level as usize
    } else if effective_level > MAX_SECTION_LEVEL {
        warnings.push(Warning::new(
            source.take_normalized_line().item,
            WarningKind::SectionHeadingLevelOutOfRange {
                level: effective_level,
                clamped: MAX_SECTION_LEVEL as usize,
            },
        ));
        MAX_SECTION_LEVEL as usize
    } else {
        effective_level as usize
    };

    Some(MatchedItem {
        item: (level, title_span),
        after: mi.after,
    })
}

fn peer_or_ancestor_section<'src>(
    source: Span<'src>,
    level: usize,
    most_recent_level: &mut usize,
    warnings: &mut Vec<Warning<'src>>,
    parser: &Parser,
) -> bool {
    // Skip over any block metadata (title, anchor, attrlist) to find the actual
    // section line. We create a temporary parser to avoid modifying the real
    // parser state.
    let mut temp_parser = Parser::default();
    let mut block_metadata =
        BlockMetadata::parse(source, MetadataContext::Block, &mut temp_parser).item;

    // The heading's effective level depends on `leveloffset`, as the live
    // parser holds it at this point.
    let mut level_offset = parser.level_offset();

    // If an attribute entry lies between the metadata and the heading, the real
    // parse applies it (see `BlockMetadata::parse_with_attribute_entries`)
    // before reading the heading, and it may change `leveloffset`. Repeat the
    // scan with the entries applied to a copy of the live parser, so that a
    // relative value (`+1`), an attribute reference, or a locked attribute
    // resolves just as it will in the real parse. The copy is only needed in
    // this uncommon case.
    if !block_metadata.is_empty()
        && Attribute::is_entry(block_metadata.block_start.discard_empty_lines())
    {
        let mut entry_parser = parser.clone();

        block_metadata = BlockMetadata::parse_with_attribute_entries(
            source,
            MetadataContext::Block,
            &mut entry_parser,
        )
        .item;

        level_offset = entry_parser.level_offset();
    }

    if block_metadata.is_discrete() {
        return false;
    }

    // Discard any blank lines between the collected metadata and the heading,
    // mirroring the tolerance `Block::parse_internal` applies on the live parse
    // path. Block metadata may be separated from its block by blank lines
    // (including the blank lines around a comment that block-metadata parsing
    // skips over), and `parse_title_line` requires a non-blank first line, so
    // without this the boundary check would miss such a heading and wrongly
    // fold the following peer/ancestor section into the current one.
    let source_after_metadata = block_metadata.block_start.discard_empty_lines();

    // Compare effective levels: the boundary heading's `leveloffset` is that of
    // the live parser (every block up to this point, including any
    // `:leveloffset:` attribute entry, has already been applied), updated by
    // any attribute entry in the metadata above the heading, while `level`
    // is the current section's own effective level. A heading whose effective
    // level is below 1 has no section representation, so `parse_title_line`
    // returns `None` and it is treated as ordinary content — exactly as an
    // un-offset level-0 heading would be.
    //
    // Any warnings the heading would raise (a clamped level, an unsupported
    // level-0 heading, ...) are discarded here: this is only a look-ahead to
    // find the section boundary, and the heading is parsed again — recording
    // those warnings once — either as a child block of this section or in the
    // enclosing scope once this section ends.
    let mut ignored_warnings = vec![];

    // A `discrete` heading has already been excluded above, so the boundary
    // look-ahead never needs the level-0 exemption; pass `discrete = false` so
    // a bare `=` here is treated as ordinary content, exactly as before.
    if let Some(mi) = parse_title_line(
        source_after_metadata,
        level_offset,
        false,
        &mut ignored_warnings,
    ) {
        let found_level = mi.item.0;

        if found_level > *most_recent_level + 1 {
            warnings.push(Warning::new(
                source.take_normalized_line().item,
                WarningKind::SectionHeadingLevelSkipped {
                    expected: *most_recent_level + 1,
                    found: found_level,
                },
            ));
        }

        *most_recent_level = found_level;

        found_level <= level
    } else {
        false
    }
}

/// Returns `true` if a section carrying the given block style is a special
/// section that does not support nested sections.
///
/// Asciidoctor treats every section style other than the numbered `sect0`–
/// `sect5` styles as a special section, and permits subsections only within the
/// `appendix`, `preface`, and `abstract` special sections. The remaining
/// well-known special sections — `glossary`, `bibliography`, `colophon`,
/// `dedication`, and `index` — forbid them.
fn special_section_forbids_subsections(style: &str) -> bool {
    matches!(
        style,
        "glossary" | "bibliography" | "colophon" | "dedication" | "index"
    )
}

/// Records a "section title out of sequence" warning for each *top-level*
/// section below level 1, the deepest level that the document root expects. The
/// nested case (a section skipping a level under its *parent section*) is
/// handled during parsing by [`peer_or_ancestor_section`]; this covers the
/// document-root case (e.g. `= Doc` followed directly by `=== X`), which that
/// boundary check never sees.
///
/// Discrete headings are not part of the section sequence and are skipped. The
/// caller leaves out a document that has no level-0 root to sequence against.
pub(crate) fn root_section_sequence_warnings<'src>(blocks: &[Block<'src>]) -> Vec<Warning<'src>> {
    blocks
        .iter()
        .filter_map(|block| match block {
            Block::Section(section)
                if section.section_type() != SectionType::Discrete && section.level() > 1 =>
            {
                Some(Warning::new(
                    section.span().take_normalized_line().item,
                    WarningKind::SectionHeadingLevelSkipped {
                        expected: 1,
                        found: section.level(),
                    },
                ))
            }
            _ => None,
        })
        .collect()
}

/// Propose a section ID from the section title.
///
/// This function is called when (1) no `id` attribute is specified explicitly,
/// and (2) the `sectids` document attribute is set.
///
/// The ID is generated as described in the AsciiDoc language definition in [How
/// a section ID is computed], following Asciidoctor's `Section.generate_id`:
///
/// 1. Tags are removed from the converted title, which is lowercased.
/// 2. Character references (`&amp;`, `&#8212;`, `&#x2014;`) and every character
///    that is not a word character, a space, a hyphen, or a period are removed.
/// 3. The `idprefix` (default `_`) is prepended.
/// 4. With an empty `idseparator`, spaces are removed. Otherwise each run of
///    spaces, periods, hyphens, and separator characters — in the prefix and
///    the title alike — becomes one separator (default `_`), and a trailing
///    separator is removed, as is a leading one when the prefix is empty.
///
/// The result can be empty (a title with no word characters and an `idprefix`
/// made only of separator characters), as it is in Asciidoctor.
///
/// [How a section ID is computed]: https://docs.asciidoctor.org/asciidoc/latest/sections/auto-ids/
fn generate_section_id(title: &str, parser: &Parser) -> String {
    // `idprefix` is not predefined: an unset one takes the default `_`
    // (Asciidoctor's `attrs['idprefix'] || '_'`), while one set to an empty
    // value stays empty. (`idseparator` is read the same way, below.)
    let idprefix = parser.attribute_value_or("idprefix", "_");

    // Real HTML tags are stripped *first*, as their own pass, via the same
    // tag-stripper `Document::doctitle_sanitized` uses — not folded into the
    // regex below alongside the "invalid character" alternative. A literal
    // `<` written in the source is already `&lt;` in the converted title, so
    // only the markup the title's own conversion produced is removed here, and
    // text written between angle brackets (`Vec<T>`) is kept.
    let title = crate::content::sanitize_title(title).to_lowercase();

    // Asciidoctor's `InvalidSectionIdCharsRx`, less its tag alternative. The
    // last alternative is lazy: it removes one character at a time, so a
    // character reference that directly follows punctuation (`)&#8201;`) is
    // still matched whole by the reference alternative at the next position
    // instead of having its `&#` swallowed by a greedy run and its digits
    // left behind.
    #[allow(clippy::unwrap_used)]
    static INVALID_SECTION_ID_CHARS: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"&(?:[a-z][a-z]+\d{0,2}|#\d{2,6}|#x[\da-f]{2,5});|[^ \w\-.]+?").unwrap()
    });

    let mut gen_id = idprefix.clone();
    gen_id.push_str(&INVALID_SECTION_ID_CHARS.replace_all(&title, ""));

    let Some(sep) = parser.id_separator() else {
        gen_id.retain(|c| c != ' ');
        return gen_id;
    };

    // Ruby's `tr_s`: every space, period, hyphen, or separator character
    // becomes the separator, and each run of them is squeezed to one.
    let mut squeezed = String::with_capacity(gen_id.len());
    let mut after_separator = false;
    for c in gen_id.chars() {
        if matches!(c, ' ' | '.' | '-') || c == sep {
            if !after_separator {
                squeezed.push(sep);
            }
            after_separator = true;
        } else {
            squeezed.push(c);
            after_separator = false;
        }
    }

    if squeezed.ends_with(sep) {
        squeezed.pop();
    }

    if idprefix.is_empty()
        && let Some(rest) = squeezed.strip_prefix(sep)
    {
        return rest.to_owned();
    }

    squeezed
}

/// Represents the type of a section.
///
/// This crate currently supports the `appendix` section style, which results in
/// special section numbering. All other sections are treated as `Normal`
/// sections.
///
/// This enum is `non_exhaustive`: further special section types may be
/// recognized as the parser grows, so a host matching on it needs a catch-all
/// arm.
#[derive(Clone, Copy, Default, Eq, Hash, PartialEq)]
#[non_exhaustive]
pub enum SectionType {
    /// Most sections are of this type.
    #[default]
    Normal,

    /// Represents a section with the style `appendix`, or a section in a
    /// level-1 section with that style.
    Appendix,

    /// Represents a discrete section heading.
    /// A discrete section heading will have no nested blocks.
    Discrete,
}

impl std::fmt::Debug for SectionType {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SectionType::Normal => write!(f, "SectionType::Normal"),
            SectionType::Appendix => write!(f, "SectionType::Appendix"),
            SectionType::Discrete => write!(f, "SectionType::Discrete"),
        }
    }
}

/// Represents an assigned section number.
///
/// Section numbers aren't assigned by default, but can be enabled using the
/// `sectnums` and `sectnumlevels` attributes as described in [Section Numbers].
///
/// [Section Numbers]: https://docs.asciidoctor.org/asciidoc/latest/sections/numbers/
#[derive(Clone, Default, Eq, Hash, PartialEq)]
pub struct SectionNumber {
    pub(crate) section_type: SectionType,
    pub(crate) components: Vec<usize>,

    // How each component is displayed when that is not as its value in Arabic
    // digits, which Asciidoctor calls the section's numeral: the letter (or,
    // more generally, `appendix-number` counter value) of the appendix an
    // appendix number belongs to, in the first component (e.g. `"A"`, or `"β"`
    // when the document sets `:appendix-number: α`); the Roman numeral of a
    // section styled `part` (`"II"` for 2); or a `chapter-number` counter value
    // that is not a positive whole number. `None` (or no entry) for a
    // component displayed as its value.
    pub(crate) numerals: Vec<Option<String>>,

    // The index of the component that holds the letter of the appendix this
    // number belongs to, if that appendix is nested in another section (`1` for
    // `1.A` and `1.A.2`). Otherwise the letter is in the first component, if
    // `section_type` is `Appendix`. (A `u8` so that it takes no extra space.)
    pub(crate) nested_appendix: Option<u8>,
}

impl SectionNumber {
    /// Return an empty appendix section number: the state before any appendix
    /// has been numbered.
    pub(crate) fn new_appendix() -> Self {
        Self {
            section_type: SectionType::Appendix,
            components: vec![],
            numerals: vec![],
            nested_appendix: None,
        }
    }

    /// Return the number of an appendix nested in the section this number
    /// belongs to: as [`nested`](Self::nested), with the appendix's `letter`.
    fn nested_appendix(&self, depth: usize, ordinal: usize, letter: String) -> Self {
        let mut number = self.nested(depth, ordinal, Some(letter));
        number.nested_appendix = u8::try_from(depth.saturating_sub(1)).ok();
        number
    }

    /// Return the number of a section nested in the one this number belongs
    /// to: this number's first `depth - 1` components (blank where it has
    /// fewer), then `value`, displayed as `numeral` when that is given.
    pub(crate) fn nested(&self, depth: usize, value: usize, numeral: Option<String>) -> Self {
        let parent_depth = depth.saturating_sub(1);

        let mut number = self.clone();
        number.components.truncate(parent_depth);
        number.components.resize(parent_depth, 0);
        number.components.push(value);
        number.numerals.truncate(parent_depth);
        number.numerals.resize(parent_depth, None);
        number.numerals.push(numeral);
        number
    }

    /// Generate the next section number with `depth` components, based on this
    /// section number.
    ///
    /// `depth` is the number of components in the new number: one more than
    /// the parent section's number, or one for a section whose parent is the
    /// document. It equals the section level unless the section skips heading
    /// levels.
    pub(crate) fn assign_next_number(&mut self, depth: usize) {
        // Drop any ID components beyond the desired depth.
        self.components.truncate(depth);

        if self.components.len() < depth {
            self.components.resize(depth, 1);
        } else if depth > 0
            && let Some(component) = self.components.get_mut(depth - 1)
        {
            *component += 1;
        }
    }

    /// Iterate over the components of the section number.
    ///
    /// A component is `0` when the ancestor section it stands for is not
    /// numbered, as happens when `sectnums` is set inside a section's body:
    /// that section is not numbered, but its subsections are. The component
    /// is displayed as an empty string, so the number reads `.1`, matching
    /// Asciidoctor.
    ///
    /// The number's [`Display`](fmt::Display) form is how a heading or a cross
    /// reference shows it, which is not always the components in Arabic
    /// digits: an appendix shows its letter (see
    /// [`appendix_letter`](Self::appendix_letter)), and a section styled `part`
    /// shows its component as a Roman numeral (`II` for `2`). A chapter's
    /// component comes from the `chapter-number` counter; should that counter
    /// hold a value that is not a positive whole number, the component is `0`
    /// and the number shows the counter value.
    pub fn components(&self) -> &[usize] {
        &self.components
    }

    /// Return the letter (or, more generally, `appendix-number` counter value)
    /// assigned to the appendix this number belongs to (e.g. `"A"`, or `"β"`
    /// when the document sets `:appendix-number: α`). For an appendix nested in
    /// another section, or a section inside such an appendix, that is the
    /// letter of the nested one (`"A"` for `1.A` and `1.A.2`).
    ///
    /// Returns `None` for normal section numbers.
    pub fn appendix_letter(&self) -> Option<&str> {
        let index = self
            .nested_appendix
            .or_else(|| (self.section_type == SectionType::Appendix).then_some(0))?;

        self.numerals.get(usize::from(index))?.as_deref()
    }
}

impl fmt::Display for SectionNumber {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(
            &self
                .components
                .iter()
                .enumerate()
                .map(|(index, x)| {
                    if let Some(Some(numeral)) = self.numerals.get(index) {
                        numeral.clone()
                    } else if index == 0 && self.section_type == SectionType::Appendix {
                        // A parsed appendix number always carries its letter;
                        // the A, B, … derivation covers directly-constructed
                        // values that don't.
                        char::from_u32(b'A' as u32 + (x - 1) as u32)
                            .unwrap_or('?')
                            .to_string()
                    } else if *x == 0 {
                        // The component of an ancestor that is not numbered.
                        String::new()
                    } else {
                        x.to_string()
                    }
                })
                .collect::<Vec<String>>()
                .join("."),
        )
    }
}

impl fmt::Debug for SectionNumber {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SectionNumber")
            .field("section_type", &self.section_type)
            .field("components", &DebugSliceReference(&self.components))
            .field("numerals", &DebugSliceReference(&self.numerals))
            .finish()
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::panic)]
    #![allow(clippy::unwrap_used)]

    use crate::{
        blocks::{metadata::BlockMetadata, section::SectionType},
        tests::prelude::*,
    };

    #[test]
    fn impl_clone() {
        // Silly test to mark the #[derive(...)] line as covered.
        let mut parser = Parser::default();
        let mut warnings: Vec<crate::warnings::Warning<'_>> = vec![];

        let b1 = crate::blocks::SectionBlock::parse(
            &BlockMetadata::new("== Section Title"),
            &mut parser,
            &mut warnings,
        )
        .unwrap();

        let b2 = b1.item.clone();
        assert_eq!(b1.item, b2);
    }

    #[test]
    fn err_empty_source() {
        let mut parser = Parser::default();
        let mut warnings: Vec<crate::warnings::Warning<'_>> = vec![];

        assert!(
            crate::blocks::SectionBlock::parse(&BlockMetadata::new(""), &mut parser, &mut warnings)
                .is_none()
        );
    }

    #[test]
    fn err_only_spaces() {
        let mut parser = Parser::default();
        let mut warnings: Vec<crate::warnings::Warning<'_>> = vec![];

        assert!(
            crate::blocks::SectionBlock::parse(
                &BlockMetadata::new("    "),
                &mut parser,
                &mut warnings
            )
            .is_none()
        );
    }

    #[test]
    fn err_not_section() {
        let mut parser = Parser::default();
        let mut warnings: Vec<crate::warnings::Warning<'_>> = vec![];

        assert!(
            crate::blocks::SectionBlock::parse(
                &BlockMetadata::new("blah blah"),
                &mut parser,
                &mut warnings
            )
            .is_none()
        );
    }

    mod asciidoc_style_headers {
        use std::ops::Deref;

        use crate::{
            blocks::{ContentModel, MediaType, metadata::BlockMetadata, section::SectionType},
            tests::prelude::*,
        };

        #[test]
        fn err_missing_space_before_title() {
            let mut parser = Parser::default();
            let mut warnings: Vec<crate::warnings::Warning<'_>> = vec![];

            assert!(
                crate::blocks::SectionBlock::parse(
                    &BlockMetadata::new("=blah blah"),
                    &mut parser,
                    &mut warnings
                )
                .is_none()
            );
        }

        #[test]
        fn simplest_section_block() {
            let mut parser = Parser::default();
            let mut warnings: Vec<crate::warnings::Warning<'_>> = vec![];

            let mi = crate::blocks::SectionBlock::parse(
                &BlockMetadata::new("== Section Title"),
                &mut parser,
                &mut warnings,
            )
            .unwrap();

            assert_eq!(mi.item.content_model(), ContentModel::Compound);
            assert_eq!(mi.item.raw_context().deref(), "section");
            assert_eq!(mi.item.resolved_context().deref(), "section");
            assert!(mi.item.declared_style().is_none());
            assert_eq!(mi.item.id().unwrap(), "_section_title");
            assert!(mi.item.roles().is_empty());
            assert!(mi.item.options().is_empty());
            assert!(mi.item.title_source().is_none());
            assert!(mi.item.title().is_none());
            assert!(mi.item.anchor().is_none());
            assert!(mi.item.anchor_reftext().is_none());
            assert!(mi.item.attrlist().is_none());
            assert_eq!(mi.item.substitution_group(), SubstitutionGroup::Normal);

            assert_eq!(
                mi.item,
                SectionBlock {
                    level: 1,
                    section_title: Content {
                        original: Span {
                            data: "Section Title",
                            line: 1,
                            col: 4,
                            offset: 3,
                        },
                        rendered: "Section Title",
                    },
                    blocks: &[],
                    source: Span {
                        data: "== Section Title",
                        line: 1,
                        col: 1,
                        offset: 0,
                    },
                    title_source: None,
                    title: None,
                    anchor: None,
                    anchor_reftext: None,
                    attrlist: None,
                    section_type: SectionType::Normal,
                    section_id: Some("_section_title"),
                    caption: None,
                    section_number: None,
                }
            );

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
        fn has_child_block() {
            let mut parser = Parser::default();
            let mut warnings: Vec<crate::warnings::Warning<'_>> = vec![];

            let mi = crate::blocks::SectionBlock::parse(
                &BlockMetadata::new("== Section Title\n\nabc"),
                &mut parser,
                &mut warnings,
            )
            .unwrap();

            assert_eq!(mi.item.content_model(), ContentModel::Compound);
            assert_eq!(mi.item.raw_context().deref(), "section");
            assert_eq!(mi.item.resolved_context().deref(), "section");
            assert!(mi.item.declared_style().is_none());
            assert_eq!(mi.item.id().unwrap(), "_section_title");
            assert!(mi.item.roles().is_empty());
            assert!(mi.item.options().is_empty());
            assert!(mi.item.title_source().is_none());
            assert!(mi.item.title().is_none());
            assert!(mi.item.anchor().is_none());
            assert!(mi.item.anchor_reftext().is_none());
            assert!(mi.item.attrlist().is_none());
            assert_eq!(mi.item.substitution_group(), SubstitutionGroup::Normal);

            assert_eq!(
                mi.item,
                SectionBlock {
                    level: 1,
                    section_title: Content {
                        original: Span {
                            data: "Section Title",
                            line: 1,
                            col: 4,
                            offset: 3,
                        },
                        rendered: "Section Title",
                    },
                    blocks: &[Block::Simple(SimpleBlock {
                        content: Content {
                            original: Span {
                                data: "abc",
                                line: 3,
                                col: 1,
                                offset: 18,
                            },
                            rendered: "abc",
                        },
                        source: Span {
                            data: "abc",
                            line: 3,
                            col: 1,
                            offset: 18,
                        },
                        style: SimpleBlockStyle::Paragraph,
                        title_source: None,
                        title: None,
                        caption: None,
                        number: None,
                        anchor: None,
                        anchor_reftext: None,
                        attrlist: None,
                    })],
                    source: Span {
                        data: "== Section Title\n\nabc",
                        line: 1,
                        col: 1,
                        offset: 0,
                    },
                    title_source: None,
                    title: None,
                    anchor: None,
                    anchor_reftext: None,
                    attrlist: None,
                    section_type: SectionType::Normal,
                    section_id: Some("_section_title"),
                    caption: None,
                    section_number: None,
                }
            );

            assert_eq!(
                mi.after,
                Span {
                    data: "",
                    line: 3,
                    col: 4,
                    offset: 21
                }
            );
        }

        #[test]
        fn has_macro_block_with_extra_blank_line() {
            let mut parser = Parser::default();
            let mut warnings: Vec<crate::warnings::Warning<'_>> = vec![];

            let mi = crate::blocks::SectionBlock::parse(
                &BlockMetadata::new(
                    "== Section Title\n\nimage::bar[alt=Sunset,width=300,height=400]\n\n",
                ),
                &mut parser,
                &mut warnings,
            )
            .unwrap();

            assert_eq!(mi.item.content_model(), ContentModel::Compound);
            assert_eq!(mi.item.raw_context().deref(), "section");
            assert_eq!(mi.item.resolved_context().deref(), "section");
            assert!(mi.item.declared_style().is_none());
            assert_eq!(mi.item.id().unwrap(), "_section_title");
            assert!(mi.item.roles().is_empty());
            assert!(mi.item.options().is_empty());
            assert!(mi.item.title_source().is_none());
            assert!(mi.item.title().is_none());
            assert!(mi.item.anchor().is_none());
            assert!(mi.item.anchor_reftext().is_none());
            assert!(mi.item.attrlist().is_none());
            assert_eq!(mi.item.substitution_group(), SubstitutionGroup::Normal);

            assert_eq!(
                mi.item,
                SectionBlock {
                    level: 1,
                    section_title: Content {
                        original: Span {
                            data: "Section Title",
                            line: 1,
                            col: 4,
                            offset: 3,
                        },
                        rendered: "Section Title",
                    },
                    blocks: &[Block::Media(MediaBlock {
                        kind: MediaType::Image,
                        target: Span {
                            data: "bar",
                            line: 3,
                            col: 8,
                            offset: 25,
                        },
                        macro_attrlist: Attrlist {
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
                                line: 3,
                                col: 12,
                                offset: 29,
                            }
                        },
                        source: Span {
                            data: "image::bar[alt=Sunset,width=300,height=400]",
                            line: 3,
                            col: 1,
                            offset: 18,
                        },
                        title_source: None,
                        title: None,
                        caption: None,
                        number: None,
                        anchor: None,
                        anchor_reftext: None,
                        attrlist: None,
                    })],
                    source: Span {
                        data: "== Section Title\n\nimage::bar[alt=Sunset,width=300,height=400]",
                        line: 1,
                        col: 1,
                        offset: 0,
                    },
                    title_source: None,
                    title: None,
                    anchor: None,
                    anchor_reftext: None,
                    attrlist: None,
                    section_type: SectionType::Normal,
                    section_id: Some("_section_title"),
                    caption: None,
                    section_number: None,
                }
            );

            assert_eq!(
                mi.after,
                Span {
                    data: "",
                    line: 5,
                    col: 1,
                    offset: 63
                }
            );
        }

        #[test]
        fn has_child_block_with_errors() {
            let mut parser = Parser::default();
            let mut warnings: Vec<crate::warnings::Warning<'_>> = vec![];

            let mi = crate::blocks::SectionBlock::parse(
                &BlockMetadata::new(
                    "== Section Title\n\nimage::bar[alt=Sunset,width=300,height=\"400]",
                ),
                &mut parser,
                &mut warnings,
            )
            .unwrap();

            assert_eq!(mi.item.content_model(), ContentModel::Compound);
            assert_eq!(mi.item.raw_context().deref(), "section");
            assert_eq!(mi.item.resolved_context().deref(), "section");
            assert!(mi.item.declared_style().is_none());
            assert_eq!(mi.item.id().unwrap(), "_section_title");
            assert!(mi.item.roles().is_empty());
            assert!(mi.item.options().is_empty());
            assert!(mi.item.title_source().is_none());
            assert!(mi.item.title().is_none());
            assert!(mi.item.anchor().is_none());
            assert!(mi.item.anchor_reftext().is_none());
            assert!(mi.item.attrlist().is_none());
            assert_eq!(mi.item.substitution_group(), SubstitutionGroup::Normal);

            assert_eq!(
                mi.item,
                SectionBlock {
                    level: 1,
                    section_title: Content {
                        original: Span {
                            data: "Section Title",
                            line: 1,
                            col: 4,
                            offset: 3,
                        },
                        rendered: "Section Title",
                    },
                    blocks: &[Block::Media(MediaBlock {
                        kind: MediaType::Image,
                        target: Span {
                            data: "bar",
                            line: 3,
                            col: 8,
                            offset: 25,
                        },
                        macro_attrlist: Attrlist {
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
                                    value: "\"400"
                                }
                            ],
                            anchor: None,
                            source: Span {
                                data: "alt=Sunset,width=300,height=\"400",
                                line: 3,
                                col: 12,
                                offset: 29,
                            }
                        },
                        source: Span {
                            data: "image::bar[alt=Sunset,width=300,height=\"400]",
                            line: 3,
                            col: 1,
                            offset: 18,
                        },
                        title_source: None,
                        title: None,
                        caption: None,
                        number: None,
                        anchor: None,
                        anchor_reftext: None,
                        attrlist: None,
                    })],
                    source: Span {
                        data: "== Section Title\n\nimage::bar[alt=Sunset,width=300,height=\"400]",
                        line: 1,
                        col: 1,
                        offset: 0,
                    },
                    title_source: None,
                    title: None,
                    anchor: None,
                    anchor_reftext: None,
                    attrlist: None,
                    section_type: SectionType::Normal,
                    section_id: Some("_section_title"),
                    caption: None,
                    section_number: None,
                }
            );

            assert_eq!(
                mi.after,
                Span {
                    data: "",
                    line: 3,
                    col: 45,
                    offset: 62
                }
            );

            assert_eq!(
                warnings,
                vec![Warning {
                    location: Span {
                        data: "alt=Sunset,width=300,height=\"400",
                        line: 3,
                        col: 12,
                        offset: 29,
                    },
                    kind: WarningKind::AttributeValueMissingTerminatingQuote,
                }]
            );
        }

        #[test]
        fn dont_stop_at_child_section() {
            let mut parser = Parser::default();
            let mut warnings: Vec<crate::warnings::Warning<'_>> = vec![];

            let mi = crate::blocks::SectionBlock::parse(
                &BlockMetadata::new("== Section Title\n\nabc\n\n=== Section 2\n\ndef"),
                &mut parser,
                &mut warnings,
            )
            .unwrap();

            assert_eq!(mi.item.content_model(), ContentModel::Compound);
            assert_eq!(mi.item.raw_context().deref(), "section");
            assert_eq!(mi.item.resolved_context().deref(), "section");
            assert!(mi.item.declared_style().is_none());
            assert_eq!(mi.item.id().unwrap(), "_section_title");
            assert!(mi.item.roles().is_empty());
            assert!(mi.item.options().is_empty());
            assert!(mi.item.title_source().is_none());
            assert!(mi.item.title().is_none());
            assert!(mi.item.anchor().is_none());
            assert!(mi.item.anchor_reftext().is_none());
            assert!(mi.item.attrlist().is_none());
            assert_eq!(mi.item.substitution_group(), SubstitutionGroup::Normal);

            assert_eq!(
                mi.item,
                SectionBlock {
                    level: 1,
                    section_title: Content {
                        original: Span {
                            data: "Section Title",
                            line: 1,
                            col: 4,
                            offset: 3,
                        },
                        rendered: "Section Title",
                    },
                    blocks: &[
                        Block::Simple(SimpleBlock {
                            content: Content {
                                original: Span {
                                    data: "abc",
                                    line: 3,
                                    col: 1,
                                    offset: 18,
                                },
                                rendered: "abc",
                            },
                            source: Span {
                                data: "abc",
                                line: 3,
                                col: 1,
                                offset: 18,
                            },
                            style: SimpleBlockStyle::Paragraph,
                            title_source: None,
                            title: None,
                            caption: None,
                            number: None,
                            anchor: None,
                            anchor_reftext: None,
                            attrlist: None,
                        }),
                        Block::Section(SectionBlock {
                            level: 2,
                            section_title: Content {
                                original: Span {
                                    data: "Section 2",
                                    line: 5,
                                    col: 5,
                                    offset: 27,
                                },
                                rendered: "Section 2",
                            },
                            blocks: &[Block::Simple(SimpleBlock {
                                content: Content {
                                    original: Span {
                                        data: "def",
                                        line: 7,
                                        col: 1,
                                        offset: 38,
                                    },
                                    rendered: "def",
                                },
                                source: Span {
                                    data: "def",
                                    line: 7,
                                    col: 1,
                                    offset: 38,
                                },
                                style: SimpleBlockStyle::Paragraph,
                                title_source: None,
                                title: None,
                                caption: None,
                                number: None,
                                anchor: None,
                                anchor_reftext: None,
                                attrlist: None,
                            })],
                            source: Span {
                                data: "=== Section 2\n\ndef",
                                line: 5,
                                col: 1,
                                offset: 23,
                            },
                            title_source: None,
                            title: None,
                            anchor: None,
                            anchor_reftext: None,
                            attrlist: None,
                            section_type: SectionType::Normal,
                            section_id: Some("_section_2"),
                            caption: None,
                            section_number: None,
                        })
                    ],
                    source: Span {
                        data: "== Section Title\n\nabc\n\n=== Section 2\n\ndef",
                        line: 1,
                        col: 1,
                        offset: 0,
                    },
                    title_source: None,
                    title: None,
                    anchor: None,
                    anchor_reftext: None,
                    attrlist: None,
                    section_type: SectionType::Normal,
                    section_id: Some("_section_title"),
                    caption: None,
                    section_number: None,
                }
            );

            assert_eq!(
                mi.after,
                Span {
                    data: "",
                    line: 7,
                    col: 4,
                    offset: 41
                }
            );
        }

        #[test]
        fn stop_at_peer_section() {
            let mut parser = Parser::default();
            let mut warnings: Vec<crate::warnings::Warning<'_>> = vec![];

            let mi = crate::blocks::SectionBlock::parse(
                &BlockMetadata::new("== Section Title\n\nabc\n\n== Section 2\n\ndef"),
                &mut parser,
                &mut warnings,
            )
            .unwrap();

            assert_eq!(mi.item.content_model(), ContentModel::Compound);
            assert_eq!(mi.item.raw_context().deref(), "section");
            assert_eq!(mi.item.resolved_context().deref(), "section");
            assert!(mi.item.declared_style().is_none());
            assert_eq!(mi.item.id().unwrap(), "_section_title");
            assert!(mi.item.roles().is_empty());
            assert!(mi.item.options().is_empty());
            assert!(mi.item.title_source().is_none());
            assert!(mi.item.title().is_none());
            assert!(mi.item.anchor().is_none());
            assert!(mi.item.anchor_reftext().is_none());
            assert!(mi.item.attrlist().is_none());
            assert_eq!(mi.item.substitution_group(), SubstitutionGroup::Normal);

            assert_eq!(
                mi.item,
                SectionBlock {
                    level: 1,
                    section_title: Content {
                        original: Span {
                            data: "Section Title",
                            line: 1,
                            col: 4,
                            offset: 3,
                        },
                        rendered: "Section Title",
                    },
                    blocks: &[Block::Simple(SimpleBlock {
                        content: Content {
                            original: Span {
                                data: "abc",
                                line: 3,
                                col: 1,
                                offset: 18,
                            },
                            rendered: "abc",
                        },
                        source: Span {
                            data: "abc",
                            line: 3,
                            col: 1,
                            offset: 18,
                        },
                        style: SimpleBlockStyle::Paragraph,
                        title_source: None,
                        title: None,
                        caption: None,
                        number: None,
                        anchor: None,
                        anchor_reftext: None,
                        attrlist: None,
                    })],
                    source: Span {
                        data: "== Section Title\n\nabc",
                        line: 1,
                        col: 1,
                        offset: 0,
                    },
                    title_source: None,
                    title: None,
                    anchor: None,
                    anchor_reftext: None,
                    attrlist: None,
                    section_type: SectionType::Normal,
                    section_id: Some("_section_title"),
                    caption: None,
                    section_number: None,
                }
            );

            assert_eq!(
                mi.after,
                Span {
                    data: "== Section 2\n\ndef",
                    line: 5,
                    col: 1,
                    offset: 23
                }
            );
        }

        #[test]
        fn stop_at_ancestor_section() {
            let mut parser = Parser::default();
            let mut warnings: Vec<crate::warnings::Warning<'_>> = vec![];

            let mi = crate::blocks::SectionBlock::parse(
                &BlockMetadata::new("=== Section Title\n\nabc\n\n== Section 2\n\ndef"),
                &mut parser,
                &mut warnings,
            )
            .unwrap();

            assert_eq!(mi.item.content_model(), ContentModel::Compound);
            assert_eq!(mi.item.raw_context().deref(), "section");
            assert_eq!(mi.item.resolved_context().deref(), "section");
            assert!(mi.item.declared_style().is_none());
            assert_eq!(mi.item.id().unwrap(), "_section_title");
            assert!(mi.item.roles().is_empty());
            assert!(mi.item.options().is_empty());
            assert!(mi.item.title_source().is_none());
            assert!(mi.item.title().is_none());
            assert!(mi.item.anchor().is_none());
            assert!(mi.item.anchor_reftext().is_none());
            assert!(mi.item.attrlist().is_none());
            assert_eq!(mi.item.substitution_group(), SubstitutionGroup::Normal);

            assert_eq!(
                mi.item,
                SectionBlock {
                    level: 2,
                    section_title: Content {
                        original: Span {
                            data: "Section Title",
                            line: 1,
                            col: 5,
                            offset: 4,
                        },
                        rendered: "Section Title",
                    },
                    blocks: &[Block::Simple(SimpleBlock {
                        content: Content {
                            original: Span {
                                data: "abc",
                                line: 3,
                                col: 1,
                                offset: 19,
                            },
                            rendered: "abc",
                        },
                        source: Span {
                            data: "abc",
                            line: 3,
                            col: 1,
                            offset: 19,
                        },
                        style: SimpleBlockStyle::Paragraph,
                        title_source: None,
                        title: None,
                        caption: None,
                        number: None,
                        anchor: None,
                        anchor_reftext: None,
                        attrlist: None,
                    })],
                    source: Span {
                        data: "=== Section Title\n\nabc",
                        line: 1,
                        col: 1,
                        offset: 0,
                    },
                    title_source: None,
                    title: None,
                    anchor: None,
                    anchor_reftext: None,
                    attrlist: None,
                    section_type: SectionType::Normal,
                    section_id: Some("_section_title"),
                    caption: None,
                    section_number: None,
                }
            );

            assert_eq!(
                mi.after,
                Span {
                    data: "== Section 2\n\ndef",
                    line: 5,
                    col: 1,
                    offset: 24
                }
            );
        }

        #[test]
        fn comment_transfer_boundary_respects_leveloffset() {
            // Under `:leveloffset: +2`, `== Parent` is level 3 and a bare
            // `= Child` is level 2 — an ancestor that must end Parent. The
            // `[[x]]` anchor and the `// comment` before `= Child` transfer to
            // it, and the section-boundary look-ahead must apply the active
            // `leveloffset` (rather than a default offset of zero) so `= Child`
            // is recognized as the boundary and lands as a sibling of Parent,
            // not nested inside it. Regression test for the boundary check
            // reading the offset from its throwaway parser.
            let doc = Parser::default().parse(
                "= Doc\n:leveloffset: +2\n\n== Parent\n\npara\n\n[[x]]\n// comment\n= Child\n\nbody",
            );

            let top: Vec<_> = doc.child_blocks().collect();
            assert_eq!(top.len(), 2, "Child must be a sibling of Parent");

            let parent = top.first().unwrap();
            let child = top.last().unwrap();
            assert_eq!(parent.id(), Some("_parent"));

            // The transferred anchor gives Child its id, and Child owns the
            // following paragraph as a child rather than sitting under Parent.
            assert_eq!(child.id(), Some("x"));
            assert!(
                parent
                    .child_blocks()
                    .all(|b| b.raw_context().as_ref() != "section")
            );
        }

        #[test]
        fn section_title_with_markup() {
            let mut parser = Parser::default();
            let mut warnings: Vec<crate::warnings::Warning<'_>> = vec![];

            let mi = crate::blocks::SectionBlock::parse(
                &BlockMetadata::new("== Section with *bold* text"),
                &mut parser,
                &mut warnings,
            )
            .unwrap();

            assert_eq!(
                mi.item.section_title_source(),
                Span {
                    data: "Section with *bold* text",
                    line: 1,
                    col: 4,
                    offset: 3,
                }
            );

            assert_eq!(
                mi.item.section_title(),
                "Section with <strong>bold</strong> text"
            );

            assert_eq!(mi.item.section_type(), SectionType::Normal);
            assert_eq!(mi.item.id().unwrap(), "_section_with_bold_text");
        }

        #[test]
        fn section_title_with_special_chars() {
            let mut parser = Parser::default();
            let mut warnings: Vec<crate::warnings::Warning<'_>> = vec![];

            let mi = crate::blocks::SectionBlock::parse(
                &BlockMetadata::new("== Section with <brackets> & ampersands"),
                &mut parser,
                &mut warnings,
            )
            .unwrap();

            assert_eq!(
                mi.item.section_title_source(),
                Span {
                    data: "Section with <brackets> & ampersands",
                    line: 1,
                    col: 4,
                    offset: 3,
                }
            );

            assert_eq!(
                mi.item.section_title(),
                "Section with &lt;brackets&gt; &amp; ampersands"
            );

            assert_eq!(mi.item.id().unwrap(), "_section_with_brackets_ampersands");
        }

        #[test]
        fn level_0_section_heading_models_sect0() {
            let mut parser = Parser::default();
            let mut warnings: Vec<crate::warnings::Warning<'_>> = vec![];

            // A bare `=` in the body is modeled as a level-0 section
            // (Asciidoctor's `sect0`), not declined. Under the
            // default (article) doctype it also raises the level-0
            // warning.
            let mi = crate::blocks::SectionBlock::parse(
                &BlockMetadata::new("= Document Title"),
                &mut parser,
                &mut warnings,
            )
            .unwrap();

            assert_eq!(mi.item.level(), 0);
            assert_eq!(mi.item.section_title(), "Document Title");

            assert_eq!(
                warnings,
                vec![Warning {
                    location: Span {
                        data: "= Document Title",
                        line: 1,
                        col: 1,
                        offset: 0,
                    },
                    kind: WarningKind::Level0SectionHeadingNotSupported,
                }]
            );
        }

        #[test]
        fn err_section_heading_level_exceeds_maximum() {
            let mut parser = Parser::default();
            let mut warnings: Vec<crate::warnings::Warning<'_>> = vec![];

            let result = crate::blocks::SectionBlock::parse(
                &BlockMetadata::new("======= Level 6 Section"),
                &mut parser,
                &mut warnings,
            );

            assert!(result.is_none());

            assert_eq!(
                warnings,
                vec![Warning {
                    location: Span {
                        data: "======= Level 6 Section",
                        line: 1,
                        col: 1,
                        offset: 0,
                    },
                    kind: WarningKind::SectionHeadingLevelExceedsMaximum { level: 6 },
                }]
            );
        }

        #[test]
        fn valid_maximum_level_5_section() {
            let mut parser = Parser::default();
            let mut warnings: Vec<crate::warnings::Warning<'_>> = vec![];

            let mi = crate::blocks::SectionBlock::parse(
                &BlockMetadata::new("====== Level 5 Section"),
                &mut parser,
                &mut warnings,
            )
            .unwrap();

            assert!(warnings.is_empty());

            assert_eq!(mi.item.level(), 5);
            assert_eq!(mi.item.section_title(), "Level 5 Section");
            assert_eq!(mi.item.section_type(), SectionType::Normal);
            assert_eq!(mi.item.id().unwrap(), "_level_5_section");
        }

        #[test]
        fn warn_section_level_skipped() {
            let mut parser = Parser::default();
            let mut warnings: Vec<crate::warnings::Warning<'_>> = vec![];

            let mi = crate::blocks::SectionBlock::parse(
                &BlockMetadata::new("== Level 1\n\n==== Level 3 (skipped level 2)"),
                &mut parser,
                &mut warnings,
            )
            .unwrap();

            assert_eq!(mi.item.level(), 1);
            assert_eq!(mi.item.section_title(), "Level 1");
            assert_eq!(mi.item.section_type(), SectionType::Normal);
            assert_eq!(mi.item.child_blocks().count(), 1);
            assert_eq!(mi.item.id().unwrap(), "_level_1");

            assert_eq!(
                warnings,
                vec![Warning {
                    location: Span {
                        data: "==== Level 3 (skipped level 2)",
                        line: 3,
                        col: 1,
                        offset: 12,
                    },
                    kind: WarningKind::SectionHeadingLevelSkipped {
                        expected: 2,
                        found: 3
                    },
                }]
            );
        }
    }

    mod markdown_style_headings {
        use std::ops::Deref;

        use crate::{
            blocks::{ContentModel, MediaType, metadata::BlockMetadata, section::SectionType},
            tests::prelude::*,
        };

        #[test]
        fn err_missing_space_before_title() {
            let mut parser = Parser::default();
            let mut warnings: Vec<crate::warnings::Warning<'_>> = vec![];

            assert!(
                crate::blocks::SectionBlock::parse(
                    &BlockMetadata::new("#blah blah"),
                    &mut parser,
                    &mut warnings
                )
                .is_none()
            );
        }

        #[test]
        fn simplest_section_block() {
            let mut parser = Parser::default();
            let mut warnings: Vec<crate::warnings::Warning<'_>> = vec![];

            let mi = crate::blocks::SectionBlock::parse(
                &BlockMetadata::new("## Section Title"),
                &mut parser,
                &mut warnings,
            )
            .unwrap();

            assert_eq!(mi.item.content_model(), ContentModel::Compound);
            assert_eq!(mi.item.raw_context().deref(), "section");
            assert_eq!(mi.item.resolved_context().deref(), "section");
            assert!(mi.item.declared_style().is_none());
            assert_eq!(mi.item.id().unwrap(), "_section_title");
            assert!(mi.item.roles().is_empty());
            assert!(mi.item.options().is_empty());
            assert!(mi.item.title_source().is_none());
            assert!(mi.item.title().is_none());
            assert!(mi.item.anchor().is_none());
            assert!(mi.item.anchor_reftext().is_none());
            assert!(mi.item.attrlist().is_none());
            assert_eq!(mi.item.substitution_group(), SubstitutionGroup::Normal);

            assert_eq!(
                mi.item,
                SectionBlock {
                    level: 1,
                    section_title: Content {
                        original: Span {
                            data: "Section Title",
                            line: 1,
                            col: 4,
                            offset: 3,
                        },
                        rendered: "Section Title",
                    },
                    blocks: &[],
                    source: Span {
                        data: "## Section Title",
                        line: 1,
                        col: 1,
                        offset: 0,
                    },
                    title_source: None,
                    title: None,
                    anchor: None,
                    anchor_reftext: None,
                    attrlist: None,
                    section_type: SectionType::Normal,
                    section_id: Some("_section_title"),
                    caption: None,
                    section_number: None,
                }
            );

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
        fn has_child_block() {
            let mut parser = Parser::default();
            let mut warnings: Vec<crate::warnings::Warning<'_>> = vec![];

            let mi = crate::blocks::SectionBlock::parse(
                &BlockMetadata::new("## Section Title\n\nabc"),
                &mut parser,
                &mut warnings,
            )
            .unwrap();

            assert_eq!(mi.item.content_model(), ContentModel::Compound);
            assert_eq!(mi.item.raw_context().deref(), "section");
            assert_eq!(mi.item.resolved_context().deref(), "section");
            assert!(mi.item.declared_style().is_none());
            assert_eq!(mi.item.id().unwrap(), "_section_title");
            assert!(mi.item.roles().is_empty());
            assert!(mi.item.options().is_empty());
            assert!(mi.item.title_source().is_none());
            assert!(mi.item.title().is_none());
            assert!(mi.item.anchor().is_none());
            assert!(mi.item.anchor_reftext().is_none());
            assert!(mi.item.attrlist().is_none());
            assert_eq!(mi.item.substitution_group(), SubstitutionGroup::Normal);

            assert_eq!(
                mi.item,
                SectionBlock {
                    level: 1,
                    section_title: Content {
                        original: Span {
                            data: "Section Title",
                            line: 1,
                            col: 4,
                            offset: 3,
                        },
                        rendered: "Section Title",
                    },
                    blocks: &[Block::Simple(SimpleBlock {
                        content: Content {
                            original: Span {
                                data: "abc",
                                line: 3,
                                col: 1,
                                offset: 18,
                            },
                            rendered: "abc",
                        },
                        source: Span {
                            data: "abc",
                            line: 3,
                            col: 1,
                            offset: 18,
                        },
                        style: SimpleBlockStyle::Paragraph,
                        title_source: None,
                        title: None,
                        caption: None,
                        number: None,
                        anchor: None,
                        anchor_reftext: None,
                        attrlist: None,
                    })],
                    source: Span {
                        data: "## Section Title\n\nabc",
                        line: 1,
                        col: 1,
                        offset: 0,
                    },
                    title_source: None,
                    title: None,
                    anchor: None,
                    anchor_reftext: None,
                    attrlist: None,
                    section_type: SectionType::Normal,
                    section_id: Some("_section_title"),
                    caption: None,
                    section_number: None,
                }
            );

            assert_eq!(
                mi.after,
                Span {
                    data: "",
                    line: 3,
                    col: 4,
                    offset: 21
                }
            );
        }

        #[test]
        fn has_macro_block_with_extra_blank_line() {
            let mut parser = Parser::default();
            let mut warnings: Vec<crate::warnings::Warning<'_>> = vec![];

            let mi = crate::blocks::SectionBlock::parse(
                &BlockMetadata::new(
                    "## Section Title\n\nimage::bar[alt=Sunset,width=300,height=400]\n\n",
                ),
                &mut parser,
                &mut warnings,
            )
            .unwrap();

            assert_eq!(mi.item.content_model(), ContentModel::Compound);
            assert_eq!(mi.item.raw_context().deref(), "section");
            assert_eq!(mi.item.resolved_context().deref(), "section");
            assert!(mi.item.declared_style().is_none());
            assert_eq!(mi.item.id().unwrap(), "_section_title");
            assert!(mi.item.roles().is_empty());
            assert!(mi.item.options().is_empty());
            assert!(mi.item.title_source().is_none());
            assert!(mi.item.title().is_none());
            assert!(mi.item.anchor().is_none());
            assert!(mi.item.anchor_reftext().is_none());
            assert!(mi.item.attrlist().is_none());
            assert_eq!(mi.item.substitution_group(), SubstitutionGroup::Normal);

            assert_eq!(
                mi.item,
                SectionBlock {
                    level: 1,
                    section_title: Content {
                        original: Span {
                            data: "Section Title",
                            line: 1,
                            col: 4,
                            offset: 3,
                        },
                        rendered: "Section Title",
                    },
                    blocks: &[Block::Media(MediaBlock {
                        kind: MediaType::Image,
                        target: Span {
                            data: "bar",
                            line: 3,
                            col: 8,
                            offset: 25,
                        },
                        macro_attrlist: Attrlist {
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
                                line: 3,
                                col: 12,
                                offset: 29,
                            }
                        },
                        source: Span {
                            data: "image::bar[alt=Sunset,width=300,height=400]",
                            line: 3,
                            col: 1,
                            offset: 18,
                        },
                        title_source: None,
                        title: None,
                        caption: None,
                        number: None,
                        anchor: None,
                        anchor_reftext: None,
                        attrlist: None,
                    })],
                    source: Span {
                        data: "## Section Title\n\nimage::bar[alt=Sunset,width=300,height=400]",
                        line: 1,
                        col: 1,
                        offset: 0,
                    },
                    title_source: None,
                    title: None,
                    anchor: None,
                    anchor_reftext: None,
                    attrlist: None,
                    section_type: SectionType::Normal,
                    section_id: Some("_section_title"),
                    caption: None,
                    section_number: None,
                }
            );

            assert_eq!(
                mi.after,
                Span {
                    data: "",
                    line: 5,
                    col: 1,
                    offset: 63
                }
            );
        }

        #[test]
        fn has_child_block_with_errors() {
            let mut parser = Parser::default();
            let mut warnings: Vec<crate::warnings::Warning<'_>> = vec![];

            let mi = crate::blocks::SectionBlock::parse(
                &BlockMetadata::new(
                    "## Section Title\n\nimage::bar[alt=Sunset,width=300,height=\"400]",
                ),
                &mut parser,
                &mut warnings,
            )
            .unwrap();

            assert_eq!(mi.item.content_model(), ContentModel::Compound);
            assert_eq!(mi.item.raw_context().deref(), "section");
            assert_eq!(mi.item.resolved_context().deref(), "section");
            assert!(mi.item.declared_style().is_none());
            assert_eq!(mi.item.id().unwrap(), "_section_title");
            assert!(mi.item.roles().is_empty());
            assert!(mi.item.options().is_empty());
            assert!(mi.item.title_source().is_none());
            assert!(mi.item.title().is_none());
            assert!(mi.item.anchor().is_none());
            assert!(mi.item.anchor_reftext().is_none());
            assert!(mi.item.attrlist().is_none());
            assert_eq!(mi.item.substitution_group(), SubstitutionGroup::Normal);

            assert_eq!(
                mi.item,
                SectionBlock {
                    level: 1,
                    section_title: Content {
                        original: Span {
                            data: "Section Title",
                            line: 1,
                            col: 4,
                            offset: 3,
                        },
                        rendered: "Section Title",
                    },
                    blocks: &[Block::Media(MediaBlock {
                        kind: MediaType::Image,
                        target: Span {
                            data: "bar",
                            line: 3,
                            col: 8,
                            offset: 25,
                        },
                        macro_attrlist: Attrlist {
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
                                    value: "\"400"
                                }
                            ],
                            anchor: None,
                            source: Span {
                                data: "alt=Sunset,width=300,height=\"400",
                                line: 3,
                                col: 12,
                                offset: 29,
                            }
                        },
                        source: Span {
                            data: "image::bar[alt=Sunset,width=300,height=\"400]",
                            line: 3,
                            col: 1,
                            offset: 18,
                        },
                        title_source: None,
                        title: None,
                        caption: None,
                        number: None,
                        anchor: None,
                        anchor_reftext: None,
                        attrlist: None,
                    })],
                    source: Span {
                        data: "## Section Title\n\nimage::bar[alt=Sunset,width=300,height=\"400]",
                        line: 1,
                        col: 1,
                        offset: 0,
                    },
                    title_source: None,
                    title: None,
                    anchor: None,
                    anchor_reftext: None,
                    attrlist: None,
                    section_type: SectionType::Normal,
                    section_id: Some("_section_title"),
                    caption: None,
                    section_number: None,
                }
            );

            assert_eq!(
                mi.after,
                Span {
                    data: "",
                    line: 3,
                    col: 45,
                    offset: 62
                }
            );

            assert_eq!(
                warnings,
                vec![Warning {
                    location: Span {
                        data: "alt=Sunset,width=300,height=\"400",
                        line: 3,
                        col: 12,
                        offset: 29,
                    },
                    kind: WarningKind::AttributeValueMissingTerminatingQuote,
                }]
            );
        }

        #[test]
        fn dont_stop_at_child_section() {
            let mut parser = Parser::default();
            let mut warnings: Vec<crate::warnings::Warning<'_>> = vec![];

            let mi = crate::blocks::SectionBlock::parse(
                &BlockMetadata::new("## Section Title\n\nabc\n\n### Section 2\n\ndef"),
                &mut parser,
                &mut warnings,
            )
            .unwrap();

            assert_eq!(mi.item.content_model(), ContentModel::Compound);
            assert_eq!(mi.item.raw_context().deref(), "section");
            assert_eq!(mi.item.resolved_context().deref(), "section");
            assert!(mi.item.declared_style().is_none());
            assert_eq!(mi.item.id().unwrap(), "_section_title");
            assert!(mi.item.roles().is_empty());
            assert!(mi.item.options().is_empty());
            assert!(mi.item.title_source().is_none());
            assert!(mi.item.title().is_none());
            assert!(mi.item.anchor().is_none());
            assert!(mi.item.anchor_reftext().is_none());
            assert!(mi.item.attrlist().is_none());
            assert_eq!(mi.item.substitution_group(), SubstitutionGroup::Normal);

            assert_eq!(
                mi.item,
                SectionBlock {
                    level: 1,
                    section_title: Content {
                        original: Span {
                            data: "Section Title",
                            line: 1,
                            col: 4,
                            offset: 3,
                        },
                        rendered: "Section Title",
                    },
                    blocks: &[
                        Block::Simple(SimpleBlock {
                            content: Content {
                                original: Span {
                                    data: "abc",
                                    line: 3,
                                    col: 1,
                                    offset: 18,
                                },
                                rendered: "abc",
                            },
                            source: Span {
                                data: "abc",
                                line: 3,
                                col: 1,
                                offset: 18,
                            },
                            style: SimpleBlockStyle::Paragraph,
                            title_source: None,
                            title: None,
                            caption: None,
                            number: None,
                            anchor: None,
                            anchor_reftext: None,
                            attrlist: None,
                        }),
                        Block::Section(SectionBlock {
                            level: 2,
                            section_title: Content {
                                original: Span {
                                    data: "Section 2",
                                    line: 5,
                                    col: 5,
                                    offset: 27,
                                },
                                rendered: "Section 2",
                            },
                            blocks: &[Block::Simple(SimpleBlock {
                                content: Content {
                                    original: Span {
                                        data: "def",
                                        line: 7,
                                        col: 1,
                                        offset: 38,
                                    },
                                    rendered: "def",
                                },
                                source: Span {
                                    data: "def",
                                    line: 7,
                                    col: 1,
                                    offset: 38,
                                },
                                style: SimpleBlockStyle::Paragraph,
                                title_source: None,
                                title: None,
                                caption: None,
                                number: None,
                                anchor: None,
                                anchor_reftext: None,
                                attrlist: None,
                            })],
                            source: Span {
                                data: "### Section 2\n\ndef",
                                line: 5,
                                col: 1,
                                offset: 23,
                            },
                            title_source: None,
                            title: None,
                            anchor: None,
                            anchor_reftext: None,
                            attrlist: None,
                            section_type: SectionType::Normal,
                            section_id: Some("_section_2"),
                            caption: None,
                            section_number: None,
                        })
                    ],
                    source: Span {
                        data: "## Section Title\n\nabc\n\n### Section 2\n\ndef",
                        line: 1,
                        col: 1,
                        offset: 0,
                    },
                    title_source: None,
                    title: None,
                    anchor: None,
                    anchor_reftext: None,
                    attrlist: None,
                    section_type: SectionType::Normal,
                    section_id: Some("_section_title"),
                    caption: None,
                    section_number: None,
                }
            );

            assert_eq!(
                mi.after,
                Span {
                    data: "",
                    line: 7,
                    col: 4,
                    offset: 41
                }
            );
        }

        #[test]
        fn stop_at_peer_section() {
            let mut parser = Parser::default();
            let mut warnings: Vec<crate::warnings::Warning<'_>> = vec![];

            let mi = crate::blocks::SectionBlock::parse(
                &BlockMetadata::new("## Section Title\n\nabc\n\n## Section 2\n\ndef"),
                &mut parser,
                &mut warnings,
            )
            .unwrap();

            assert_eq!(mi.item.content_model(), ContentModel::Compound);
            assert_eq!(mi.item.raw_context().deref(), "section");
            assert_eq!(mi.item.resolved_context().deref(), "section");
            assert!(mi.item.declared_style().is_none());
            assert_eq!(mi.item.id().unwrap(), "_section_title");
            assert!(mi.item.roles().is_empty());
            assert!(mi.item.options().is_empty());
            assert!(mi.item.title_source().is_none());
            assert!(mi.item.title().is_none());
            assert!(mi.item.anchor().is_none());
            assert!(mi.item.anchor_reftext().is_none());
            assert!(mi.item.attrlist().is_none());
            assert_eq!(mi.item.substitution_group(), SubstitutionGroup::Normal);

            assert_eq!(
                mi.item,
                SectionBlock {
                    level: 1,
                    section_title: Content {
                        original: Span {
                            data: "Section Title",
                            line: 1,
                            col: 4,
                            offset: 3,
                        },
                        rendered: "Section Title",
                    },
                    blocks: &[Block::Simple(SimpleBlock {
                        content: Content {
                            original: Span {
                                data: "abc",
                                line: 3,
                                col: 1,
                                offset: 18,
                            },
                            rendered: "abc",
                        },
                        source: Span {
                            data: "abc",
                            line: 3,
                            col: 1,
                            offset: 18,
                        },
                        style: SimpleBlockStyle::Paragraph,
                        title_source: None,
                        title: None,
                        caption: None,
                        number: None,
                        anchor: None,
                        anchor_reftext: None,
                        attrlist: None,
                    })],
                    source: Span {
                        data: "## Section Title\n\nabc",
                        line: 1,
                        col: 1,
                        offset: 0,
                    },
                    title_source: None,
                    title: None,
                    anchor: None,
                    anchor_reftext: None,
                    attrlist: None,
                    section_type: SectionType::Normal,
                    section_id: Some("_section_title"),
                    caption: None,
                    section_number: None,
                }
            );

            assert_eq!(
                mi.after,
                Span {
                    data: "## Section 2\n\ndef",
                    line: 5,
                    col: 1,
                    offset: 23
                }
            );
        }

        #[test]
        fn stop_at_ancestor_section() {
            let mut parser = Parser::default();
            let mut warnings: Vec<crate::warnings::Warning<'_>> = vec![];

            let mi = crate::blocks::SectionBlock::parse(
                &BlockMetadata::new("### Section Title\n\nabc\n\n## Section 2\n\ndef"),
                &mut parser,
                &mut warnings,
            )
            .unwrap();

            assert_eq!(mi.item.content_model(), ContentModel::Compound);
            assert_eq!(mi.item.raw_context().deref(), "section");
            assert_eq!(mi.item.resolved_context().deref(), "section");
            assert!(mi.item.declared_style().is_none());
            assert_eq!(mi.item.id().unwrap(), "_section_title");
            assert!(mi.item.roles().is_empty());
            assert!(mi.item.options().is_empty());
            assert!(mi.item.title_source().is_none());
            assert!(mi.item.title().is_none());
            assert!(mi.item.anchor().is_none());
            assert!(mi.item.anchor_reftext().is_none());
            assert!(mi.item.attrlist().is_none());
            assert_eq!(mi.item.substitution_group(), SubstitutionGroup::Normal);

            assert_eq!(
                mi.item,
                SectionBlock {
                    level: 2,
                    section_title: Content {
                        original: Span {
                            data: "Section Title",
                            line: 1,
                            col: 5,
                            offset: 4,
                        },
                        rendered: "Section Title",
                    },
                    blocks: &[Block::Simple(SimpleBlock {
                        content: Content {
                            original: Span {
                                data: "abc",
                                line: 3,
                                col: 1,
                                offset: 19,
                            },
                            rendered: "abc",
                        },
                        source: Span {
                            data: "abc",
                            line: 3,
                            col: 1,
                            offset: 19,
                        },
                        style: SimpleBlockStyle::Paragraph,
                        title_source: None,
                        title: None,
                        caption: None,
                        number: None,
                        anchor: None,
                        anchor_reftext: None,
                        attrlist: None,
                    })],
                    source: Span {
                        data: "### Section Title\n\nabc",
                        line: 1,
                        col: 1,
                        offset: 0,
                    },
                    title_source: None,
                    title: None,
                    anchor: None,
                    anchor_reftext: None,
                    attrlist: None,
                    section_type: SectionType::Normal,
                    section_id: Some("_section_title"),
                    caption: None,
                    section_number: None,
                }
            );

            assert_eq!(
                mi.after,
                Span {
                    data: "## Section 2\n\ndef",
                    line: 5,
                    col: 1,
                    offset: 24
                }
            );
        }

        #[test]
        fn section_title_with_markup() {
            let mut parser = Parser::default();
            let mut warnings: Vec<crate::warnings::Warning<'_>> = vec![];

            let mi = crate::blocks::SectionBlock::parse(
                &BlockMetadata::new("## Section with *bold* text"),
                &mut parser,
                &mut warnings,
            )
            .unwrap();

            assert_eq!(
                mi.item.section_title_source(),
                Span {
                    data: "Section with *bold* text",
                    line: 1,
                    col: 4,
                    offset: 3,
                }
            );

            assert_eq!(
                mi.item.section_title(),
                "Section with <strong>bold</strong> text"
            );

            assert_eq!(mi.item.section_type(), SectionType::Normal);
            assert_eq!(mi.item.id().unwrap(), "_section_with_bold_text");
        }

        #[test]
        fn section_title_with_special_chars() {
            let mut parser = Parser::default();
            let mut warnings: Vec<crate::warnings::Warning<'_>> = vec![];

            let mi = crate::blocks::SectionBlock::parse(
                &BlockMetadata::new("## Section with <brackets> & ampersands"),
                &mut parser,
                &mut warnings,
            )
            .unwrap();

            assert_eq!(
                mi.item.section_title_source(),
                Span {
                    data: "Section with <brackets> & ampersands",
                    line: 1,
                    col: 4,
                    offset: 3,
                }
            );

            assert_eq!(
                mi.item.section_title(),
                "Section with &lt;brackets&gt; &amp; ampersands"
            );

            assert_eq!(mi.item.section_type(), SectionType::Normal);
        }

        #[test]
        fn level_0_section_heading_models_sect0() {
            let mut parser = Parser::default();
            let mut warnings: Vec<crate::warnings::Warning<'_>> = vec![];

            // A bare `#` (the Markdown-style level-0 marker) in the body is
            // modeled as a level-0 section (Asciidoctor's `sect0`), not
            // declined. Under the default (article) doctype it also
            // raises the level-0 warning.
            let mi = crate::blocks::SectionBlock::parse(
                &BlockMetadata::new("# Document Title"),
                &mut parser,
                &mut warnings,
            )
            .unwrap();

            assert_eq!(mi.item.level(), 0);
            assert_eq!(mi.item.section_title(), "Document Title");

            assert_eq!(
                warnings,
                vec![Warning {
                    location: Span {
                        data: "# Document Title",
                        line: 1,
                        col: 1,
                        offset: 0,
                    },
                    kind: WarningKind::Level0SectionHeadingNotSupported,
                }]
            );
        }

        #[test]
        fn err_section_heading_level_exceeds_maximum() {
            let mut parser = Parser::default();
            let mut warnings: Vec<crate::warnings::Warning<'_>> = vec![];

            let result = crate::blocks::SectionBlock::parse(
                &BlockMetadata::new("####### Level 6 Section"),
                &mut parser,
                &mut warnings,
            );

            assert!(result.is_none());

            assert_eq!(
                warnings,
                vec![Warning {
                    location: Span {
                        data: "####### Level 6 Section",
                        line: 1,
                        col: 1,
                        offset: 0,
                    },
                    kind: WarningKind::SectionHeadingLevelExceedsMaximum { level: 6 },
                }]
            );
        }

        #[test]
        fn valid_maximum_level_5_section() {
            let mut parser = Parser::default();
            let mut warnings: Vec<crate::warnings::Warning<'_>> = vec![];

            let mi = crate::blocks::SectionBlock::parse(
                &BlockMetadata::new("###### Level 5 Section"),
                &mut parser,
                &mut warnings,
            )
            .unwrap();

            assert!(warnings.is_empty());

            assert_eq!(mi.item.level(), 5);
            assert_eq!(mi.item.section_title(), "Level 5 Section");
            assert_eq!(mi.item.section_type(), SectionType::Normal);
            assert_eq!(mi.item.id().unwrap(), "_level_5_section");
        }

        #[test]
        fn warn_section_level_skipped() {
            let mut parser = Parser::default();
            let mut warnings: Vec<crate::warnings::Warning<'_>> = vec![];

            let mi = crate::blocks::SectionBlock::parse(
                &BlockMetadata::new("## Level 1\n\n#### Level 3 (skipped level 2)"),
                &mut parser,
                &mut warnings,
            )
            .unwrap();

            assert_eq!(mi.item.level(), 1);
            assert_eq!(mi.item.section_title(), "Level 1");
            assert_eq!(mi.item.section_type(), SectionType::Normal);
            assert_eq!(mi.item.child_blocks().count(), 1);
            assert_eq!(mi.item.id().unwrap(), "_level_1");

            assert_eq!(
                warnings,
                vec![Warning {
                    location: Span {
                        data: "#### Level 3 (skipped level 2)",
                        line: 3,
                        col: 1,
                        offset: 12,
                    },
                    kind: WarningKind::SectionHeadingLevelSkipped {
                        expected: 2,
                        found: 3
                    },
                }]
            );
        }
    }

    #[test]
    fn warn_multiple_section_levels_skipped() {
        let mut parser = Parser::default();
        let mut warnings: Vec<crate::warnings::Warning<'_>> = vec![];

        let mi = crate::blocks::SectionBlock::parse(
            &BlockMetadata::new("== Level 1\n\n===== Level 4 (skipped levels 2 and 3)"),
            &mut parser,
            &mut warnings,
        )
        .unwrap();

        assert_eq!(mi.item.level(), 1);
        assert_eq!(mi.item.section_title(), "Level 1");
        assert_eq!(mi.item.section_type(), SectionType::Normal);
        assert_eq!(mi.item.child_blocks().count(), 1);
        assert_eq!(mi.item.id().unwrap(), "_level_1");

        assert_eq!(
            warnings,
            vec![Warning {
                location: Span {
                    data: "===== Level 4 (skipped levels 2 and 3)",
                    line: 3,
                    col: 1,
                    offset: 12,
                },
                kind: WarningKind::SectionHeadingLevelSkipped {
                    expected: 2,
                    found: 4
                },
            }]
        );
    }

    #[test]
    fn no_warning_for_consecutive_section_levels() {
        let mut parser = Parser::default();
        let mut warnings: Vec<crate::warnings::Warning<'_>> = vec![];

        let mi = crate::blocks::SectionBlock::parse(
            &BlockMetadata::new("== Level 1\n\n=== Level 2 (no skip)"),
            &mut parser,
            &mut warnings,
        )
        .unwrap();

        assert_eq!(mi.item.level(), 1);
        assert_eq!(mi.item.section_title(), "Level 1");
        assert_eq!(mi.item.section_type(), SectionType::Normal);
        assert_eq!(mi.item.child_blocks().count(), 1);
        assert_eq!(mi.item.id().unwrap(), "_level_1");

        assert!(warnings.is_empty());
    }

    #[test]
    fn section_id_generation_basic() {
        let input = "== Section One";
        let mut parser = Parser::default();
        let document = parser.parse(input);

        if let Some(crate::blocks::Block::Section(section)) = document.child_blocks().next() {
            assert_eq!(section.id(), Some("_section_one"));
        } else {
            panic!("Expected section block");
        }
    }

    #[test]
    fn section_id_generation_with_special_characters() {
        let input = "== We're back! & Company";
        let mut parser = Parser::default();
        let document = parser.parse(input);

        if let Some(crate::blocks::Block::Section(section)) = document.child_blocks().next() {
            assert_eq!(section.id(), Some("_were_back_company"));
        } else {
            panic!("Expected section block");
        }
    }

    #[test]
    fn section_id_generation_with_entities() {
        let input = "== Ben &amp; Jerry &#34;Ice Cream&#34;";
        let mut parser = Parser::default();
        let document = parser.parse(input);

        if let Some(crate::blocks::Block::Section(section)) = document.child_blocks().next() {
            assert_eq!(section.id(), Some("_ben_jerry_ice_cream"));
        } else {
            panic!("Expected section block");
        }
    }

    #[test]
    fn section_id_generation_disabled_when_sectids_unset() {
        let input = ":!sectids:\n\n== Section One";
        let mut parser = Parser::default();
        let document = parser.parse(input);

        if let Some(crate::blocks::Block::Section(section)) = document.child_blocks().next() {
            assert_eq!(section.id(), None);
        } else {
            panic!("Expected section block");
        }
    }

    #[test]
    fn section_id_generation_with_custom_prefix() {
        let input = ":idprefix: id_\n\n== Section One";
        let mut parser = Parser::default();
        let document = parser.parse(input);

        if let Some(crate::blocks::Block::Section(section)) = document.child_blocks().next() {
            assert_eq!(section.id(), Some("id_section_one"));
        } else {
            panic!("Expected section block");
        }
    }

    #[test]
    fn section_id_generation_with_custom_separator() {
        let input = ":idseparator: -\n\n== Section One";
        let mut parser = Parser::default();
        let document = parser.parse(input);

        if let Some(crate::blocks::Block::Section(section)) = document.child_blocks().next() {
            assert_eq!(section.id(), Some("_section-one"));
        } else {
            panic!("Expected section block");
        }
    }

    #[test]
    fn section_id_generation_with_empty_prefix() {
        let input = ":idprefix:\n\n== Section One";
        let mut parser = Parser::default();
        let document = parser.parse(input);

        if let Some(crate::blocks::Block::Section(section)) = document.child_blocks().next() {
            assert_eq!(section.id(), Some("section_one"));
        } else {
            panic!("Expected section block");
        }
    }

    #[test]
    fn section_id_generation_removes_trailing_separator() {
        let input = ":idseparator: -\n\n== Section Title-";
        let mut parser = Parser::default();
        let document = parser.parse(input);

        if let Some(crate::blocks::Block::Section(section)) = document.child_blocks().next() {
            assert_eq!(section.id(), Some("_section-title"));
        } else {
            panic!("Expected section block");
        }
    }

    #[test]
    fn section_id_generation_removes_leading_separator_when_prefix_empty() {
        let input = ":idprefix:\n:idseparator: -\n\n== -Section Title";
        let mut parser = Parser::default();
        let document = parser.parse(input);

        if let Some(crate::blocks::Block::Section(section)) = document.child_blocks().next() {
            assert_eq!(section.id(), Some("section-title"));
        } else {
            panic!("Expected section block");
        }
    }

    #[test]
    fn section_id_generation_handles_multiple_trailing_separators() {
        let input = ":idseparator: _\n\n== Title with Multiple Dots...";
        let mut parser = Parser::default();
        let document = parser.parse(input);

        if let Some(crate::blocks::Block::Section(section)) = document.child_blocks().next() {
            assert_eq!(section.id(), Some("_title_with_multiple_dots"));
        } else {
            panic!("Expected section block");
        }
    }

    #[test]
    fn warn_duplicate_manual_section_id() {
        let input = "[#my_id]\n== First Section\n\n[#my_id]\n== Second Section";
        let mut parser = Parser::default();
        let document = parser.parse(input);

        let mut warnings = document.warnings();

        assert_eq!(
            warnings.next().unwrap(),
            Warning {
                location: Span {
                    data: "[#my_id]\n== Second Section",
                    line: 4,
                    col: 1,
                    offset: 27,
                },
                kind: WarningKind::DuplicateId {
                    id: "my_id".to_owned()
                },
            }
        );

        assert!(warnings.next().is_none());
    }

    #[test]
    fn section_with_custom_reftext_attribute() {
        let input = "[reftext=\"Custom Reference Text\"]\n== Section Title";
        let mut parser = Parser::default();
        let document = parser.parse(input);

        if let Some(crate::blocks::Block::Section(section)) = document.child_blocks().next() {
            assert_eq!(section.id(), Some("_section_title"));
        } else {
            panic!("Expected section block");
        }

        let catalog = document.catalog();
        let entry = catalog.entry("_section_title");
        assert!(entry.is_some());
        assert_eq!(
            entry.unwrap().reftext,
            Some("Custom Reference Text".to_string())
        );
    }

    #[test]
    fn section_without_reftext_uses_title() {
        let input = "== Section Title";
        let mut parser = Parser::default();
        let document = parser.parse(input);

        if let Some(crate::blocks::Block::Section(section)) = document.child_blocks().next() {
            assert_eq!(section.id(), Some("_section_title"));
        } else {
            panic!("Expected section block");
        }

        let catalog = document.catalog();
        let entry = catalog.entry("_section_title");
        assert!(entry.is_some());
        assert_eq!(entry.unwrap().reftext, Some("Section Title".to_string()));
    }

    // Each expected reference text in the four tests below is the link text
    // Asciidoctor 2.0.26 gives a cross reference to the section.

    #[test]
    fn section_reftext_attribute_takes_the_reftext_substitutions() {
        // An explicit reference text is source text: special characters,
        // quotes, and replacements are applied before it is registered.
        let document =
            Parser::default().parse("[reftext=\"Ref *Text* & <x> (C)\"]\n== Section Title");

        assert_eq!(
            document
                .catalog()
                .entry("_section_title")
                .unwrap()
                .reftext
                .as_deref(),
            Some("Ref <strong>Text</strong> &amp; &lt;x&gt; &#169;")
        );
    }

    #[test]
    fn section_block_anchor_reftext_takes_the_reftext_substitutions() {
        let document = Parser::default().parse("[[s1,Ref *Text* & <x> (C)]]\n== Section Title");

        assert_eq!(
            document.catalog().entry("s1").unwrap().reftext.as_deref(),
            Some("Ref <strong>Text</strong> &amp; &lt;x&gt; &#169;")
        );
    }

    #[test]
    fn section_embedded_anchor_reftext_takes_the_reftext_substitutions() {
        let document = Parser::default().parse("== Section Title [[s1,Ref *Text* & <x> (C)]]");

        assert_eq!(
            document.catalog().entry("s1").unwrap().reftext.as_deref(),
            Some("Ref <strong>Text</strong> &amp; &lt;x&gt; &#169;")
        );
    }

    #[test]
    fn section_title_used_as_reftext_is_not_substituted_again() {
        // With no explicit reference text the title names the section. It is
        // rendered already, and escaping it again would break it.
        let document = Parser::default().parse("== Section *Title* & <x> (C)");

        assert_eq!(
            document
                .catalog()
                .entry("_section_title_x")
                .unwrap()
                .reftext
                .as_deref(),
            Some("Section <strong>Title</strong> &amp; &lt;x&gt; &#169;")
        );
    }

    /// A reftext in an anchor embedded at the end of a section title
    /// (`== Title [[id,reftext]]`), and how it combines with a `reftext`
    /// attribute. Expected values are Asciidoctor 2.0.26's output.
    mod embedded_anchor_reftext {
        use crate::tests::prelude::*;

        fn reftext_of(doc: &crate::Document, id: &str) -> Option<String> {
            doc.catalog()
                .entry(id)
                .and_then(|entry| entry.reftext.clone())
        }

        #[test]
        fn wins_over_a_reftext_attribute() {
            // Asciidoctor's `Parser.initialize_section` overwrites the
            // `reftext` attribute with the reftext parsed from the title, so
            // the attribute's text is not the section's reference text and a
            // natural cross reference does not find the section by it. A
            // forward reference sees the same reference text.
            let doc = Parser::default().parse(concat!(
                "see <<s1>> early\n",
                "\n",
                "[reftext=\"From Attribute\"]\n",
                "== Sect [[s1,From Anchor]]\n",
                "\n",
                "see <<s1>>, <<From Anchor>> and <<From Attribute>>\n",
            ));

            assert_eq!(
                rendered_paragraphs(&doc),
                [
                    r##"see <a href="#s1">From Anchor</a> early"##,
                    concat!(
                        r##"see <a href="#s1">From Anchor</a>, "##,
                        r##"<a href="#s1">From Anchor</a> and "##,
                        r##"<a href="#From Attribute">[From Attribute]</a>"##,
                    ),
                ]
            );

            assert_eq!(reftext_of(&doc, "s1").as_deref(), Some("From Anchor"));
            assert_eq!(doc.catalog().resolve_id("From Anchor"), Some("s1"));
            assert_eq!(doc.catalog().resolve_id("From Attribute"), None);
        }

        #[test]
        fn without_reftext_leaves_the_attribute_in_place() {
            let doc = Parser::default().parse(concat!(
                "[reftext=\"From Attribute\"]\n",
                "== Sect [[s1]]\n",
                "\n",
                "see <<s1>> and <<From Attribute>>\n",
            ));

            assert_eq!(
                rendered_paragraphs(&doc),
                [concat!(
                    r##"see <a href="#s1">From Attribute</a> and "##,
                    r##"<a href="#s1">From Attribute</a>"##,
                )]
            );

            assert_eq!(reftext_of(&doc, "s1").as_deref(), Some("From Attribute"));
        }

        #[test]
        fn without_a_reftext_attribute() {
            let doc = Parser::default().parse(concat!(
                "== Sect [[s1,From Anchor]]\n",
                "\n",
                "see <<s1>> and <<From Anchor>>\n",
            ));

            assert_eq!(
                rendered_paragraphs(&doc),
                [concat!(
                    r##"see <a href="#s1">From Anchor</a> and "##,
                    r##"<a href="#s1">From Anchor</a>"##,
                )]
            );

            assert_eq!(reftext_of(&doc, "s1").as_deref(), Some("From Anchor"));
        }

        #[test]
        fn is_explicit_for_xrefstyle() {
            // The reference text is explicit either way, so a numbered
            // section and an appendix take no signifier under `full`.
            let doc = Parser::default().parse(concat!(
                ":sectnums:\n",
                ":xrefstyle: full\n",
                "\n",
                "[reftext=\"From Attribute\"]\n",
                "== Sect [[s1,From Anchor]]\n",
                "\n",
                "see <<s1>>\n",
                "\n",
                "[appendix]\n",
                "[reftext=\"Appx Attribute\"]\n",
                "== Appx [[a1,Appx Anchor]]\n",
                "\n",
                "see <<a1>>\n",
            ));

            assert_eq!(
                rendered_paragraphs(&doc),
                [
                    r##"see <a href="#s1">From Anchor</a>"##,
                    r##"see <a href="#a1">Appx Anchor</a>"##,
                ]
            );
        }

        #[test]
        fn takes_the_reftext_substitutions_once() {
            // Special characters, quotes and replacements, each applied once:
            // the `&` is escaped a single time.
            let doc = Parser::default().parse(concat!(
                "[reftext=\"From Attribute\"]\n",
                "== Sect [[s1,Don't *it* -- A & B (C)]]\n",
                "\n",
                "see <<s1>>\n",
            ));

            assert_eq!(
                rendered_paragraphs(&doc),
                [concat!(
                    r##"see <a href="#s1">Don&#8217;t <strong>it</strong>"##,
                    r##"&#8201;&#8212;&#8201;A &amp; B &#169;</a>"##,
                )]
            );
        }

        #[test]
        fn wins_over_a_reftext_attribute_on_a_discrete_heading() {
            // Asciidoctor parses a discrete heading's title the same way and
            // makes the same overwrite.
            let doc = Parser::default().parse(concat!(
                "[discrete]\n",
                "[reftext=\"From Attribute\"]\n",
                "== Discrete [[d1,From Anchor]]\n",
                "\n",
                "see <<d1>>\n",
            ));

            assert_eq!(
                rendered_paragraphs(&doc),
                [r##"see <a href="#d1">From Anchor</a>"##]
            );
        }

        #[test]
        fn is_not_the_reftext_when_an_id_is_given_above_the_heading() {
            // With an ID above the heading, the title anchor is an ordinary
            // inline anchor, so the section keeps the reftext from the lines
            // above it: here the attribute, given after the block anchor.
            for source in [
                "[#b1,reftext=\"From Attribute\"]\n== Sect [[s1,From Anchor]]\n\nsee <<b1>>\n",
                "[[b1,From Block Anchor]]\n[reftext=\"From Attribute\"]\n== Sect [[s1,From Anchor]]\n\nsee <<b1>>\n",
            ] {
                let doc = Parser::default().parse(source);

                let Some(crate::blocks::Block::Section(section)) = doc.child_blocks().next() else {
                    panic!("Expected section block");
                };
                assert_eq!(section.id(), Some("b1"));
                assert_eq!(section.section_title(), r#"Sect <a id="s1"></a>"#);

                assert_eq!(
                    rendered_paragraphs(&doc),
                    [r##"see <a href="#b1">From Attribute</a>"##]
                );
                assert_eq!(reftext_of(&doc, "b1").as_deref(), Some("From Attribute"));
            }
        }
    }

    /// A `reftext` attribute line and a `[[id,reftext]]` block anchor line
    /// above a section heading: Asciidoctor writes both into the same
    /// `reftext` attribute, so whichever line comes last wins. Expected
    /// values are Asciidoctor 2.0.26's output.
    mod block_anchor_and_reftext_attribute {
        use crate::tests::prelude::*;

        fn reftext_of(doc: &crate::Document, id: &str) -> Option<String> {
            doc.catalog()
                .entry(id)
                .and_then(|entry| entry.reftext.clone())
        }

        #[test]
        fn anchor_below_the_attribute_wins() {
            let doc = Parser::default().parse(concat!(
                "[reftext=\"From Attribute\"]\n",
                "[[b1,From Block Anchor]]\n",
                "== Sect\n",
                "\n",
                "see <<b1>>, <<From Block Anchor>> and <<From Attribute>>\n",
            ));

            assert_eq!(
                rendered_paragraphs(&doc),
                [concat!(
                    r##"see <a href="#b1">From Block Anchor</a>, "##,
                    r##"<a href="#b1">From Block Anchor</a> and "##,
                    r##"<a href="#From Attribute">[From Attribute]</a>"##,
                )]
            );

            assert_eq!(reftext_of(&doc, "b1").as_deref(), Some("From Block Anchor"));

            // The anchor's own reftext is still reported as such.
            let Some(crate::blocks::Block::Section(section)) = doc.child_blocks().next() else {
                panic!("Expected section block");
            };
            assert_eq!(
                section.anchor_reftext().map(|span| span.data()),
                Some("From Block Anchor")
            );
        }

        #[test]
        fn attribute_below_the_anchor_wins() {
            let doc = Parser::default().parse(concat!(
                "[[b1,From Block Anchor]]\n",
                "[reftext=\"From Attribute\"]\n",
                "== Sect\n",
                "\n",
                "see <<b1>>\n",
            ));

            assert_eq!(
                rendered_paragraphs(&doc),
                [r##"see <a href="#b1">From Attribute</a>"##]
            );
        }

        #[test]
        fn id_and_reftext_in_one_attribute_line() {
            let doc = Parser::default()
                .parse("[#b1,reftext=\"From Attribute\"]\n== Sect\n\nsee <<b1>>\n");

            assert_eq!(
                rendered_paragraphs(&doc),
                [r##"see <a href="#b1">From Attribute</a>"##]
            );
        }

        #[test]
        fn anchor_below_the_attribute_wins_over_a_title_anchor() {
            // With an ID above the heading, the title anchor is an ordinary
            // inline anchor and supplies no reftext.
            let doc = Parser::default().parse(concat!(
                "[reftext=\"From Attribute\"]\n",
                "[[b1,From Block Anchor]]\n",
                "== Sect [[s1,From Anchor]]\n",
                "\n",
                "see <<b1>>\n",
            ));

            assert_eq!(
                rendered_paragraphs(&doc),
                [r##"see <a href="#b1">From Block Anchor</a>"##]
            );
        }

        #[test]
        fn later_anchor_wins_over_an_attribute_between_two_anchors() {
            let doc = Parser::default().parse(concat!(
                "[[b1,First Anchor]]\n",
                "[reftext=\"From Attribute\"]\n",
                "[[b1,Second Anchor]]\n",
                "== Sect\n",
                "\n",
                "see <<b1>>\n",
            ));

            assert_eq!(
                rendered_paragraphs(&doc),
                [r##"see <a href="#b1">Second Anchor</a>"##]
            );
        }

        #[test]
        fn plain_anchor_below_the_attribute_keeps_the_attribute() {
            // `[[b2]]` replaces the ID but sets no reftext.
            let doc = Parser::default().parse(concat!(
                "[[b1,From Block Anchor]]\n",
                "[reftext=\"From Attribute\"]\n",
                "[[b2]]\n",
                "== Sect\n",
                "\n",
                "see <<b2>>\n",
            ));

            assert_eq!(
                rendered_paragraphs(&doc),
                [r##"see <a href="#b2">From Attribute</a>"##]
            );
        }

        #[test]
        fn later_id_keeps_the_anchor_reftext() {
            // A later `[#b2]` replaces only the ID, so the anchor's reftext
            // moves with it and `b1` is no longer defined.
            let doc = Parser::default().parse(concat!(
                "[[b1,From Block Anchor]]\n",
                "[#b2]\n",
                "== Sect\n",
                "\n",
                "see <<b2>> and <<b1>>\n",
            ));

            assert_eq!(
                rendered_paragraphs(&doc),
                [concat!(
                    r##"see <a href="#b2">From Block Anchor</a> and "##,
                    r##"<a href="#b1">[b1]</a>"##,
                )]
            );
        }

        #[test]
        fn is_explicit_for_xrefstyle() {
            // Either way the reference text is explicit, so a numbered
            // section and an appendix take no signifier under `full`.
            let doc = Parser::default().parse(concat!(
                ":sectnums:\n",
                ":xrefstyle: full\n",
                "\n",
                "[reftext=\"From Attribute\"]\n",
                "[[b1,From Block Anchor]]\n",
                "== Sect\n",
                "\n",
                "see <<b1>>\n",
                "\n",
                "[appendix]\n",
                "[reftext=\"Appx Attribute\"]\n",
                "[[a1,Appx Anchor]]\n",
                "== Appx\n",
                "\n",
                "see <<a1>>\n",
                "\n",
                "[[b3,From Block Anchor]]\n",
                "[reftext=\"Later Attribute\"]\n",
                "== Third\n",
                "\n",
                "see <<b3>>\n",
            ));

            assert_eq!(
                rendered_paragraphs(&doc),
                [
                    r##"see <a href="#b1">From Block Anchor</a>"##,
                    r##"see <a href="#a1">Appx Anchor</a>"##,
                    r##"see <a href="#b3">Later Attribute</a>"##,
                ]
            );
        }

        #[test]
        fn discrete_heading() {
            let doc = Parser::default().parse(concat!(
                "[discrete]\n",
                "[reftext=\"From Attribute\"]\n",
                "[[h1,From Block Anchor]]\n",
                "== Heading\n",
                "\n",
                "see <<h1>>\n",
            ));

            assert_eq!(
                rendered_paragraphs(&doc),
                [r##"see <a href="#h1">From Block Anchor</a>"##]
            );
        }
    }

    mod embedded_anchor_reftext_attribute_references {
        use crate::tests::prelude::*;

        fn reftext_of(doc: &crate::Document, id: &str) -> Option<String> {
            doc.catalog()
                .entry(id)
                .and_then(|entry| entry.reftext.clone())
        }

        #[test]
        fn are_kept_as_typed() {
            // Asciidoctor 2.0.26 keeps an embedded-anchor reftext as typed: its
            // `parse_section_title` never substitutes attributes in it.
            let doc = Parser::default().parse(concat!(
                ":name: Value\n",
                "\n",
                "== Sect [[s1,Anchor {name}]]\n",
                "\n",
                "see <<s1>>\n",
            ));

            assert_eq!(
                rendered_paragraphs(&doc),
                [r##"see <a href="#s1">Anchor {name}</a>"##]
            );
            assert_eq!(reftext_of(&doc, "s1").as_deref(), Some("Anchor {name}"));
            assert_eq!(doc.catalog().resolve_id("Anchor {name}"), Some("s1"));
            assert_eq!(doc.catalog().resolve_id("Anchor Value"), None);
        }

        #[test]
        fn natural_cross_references_do_not_resolve() {
            // The cross-reference target has its attribute references resolved
            // (`Anchor Value`), which is not the section's reference text, so
            // neither form finds the section.
            let doc = Parser::default().parse(concat!(
                ":name: Value\n",
                "\n",
                "== Sect [[s1,Anchor {name}]]\n",
                "\n",
                "see <<Anchor {name}>>\n",
                "\n",
                "see <<Anchor Value>>\n",
            ));

            assert_eq!(
                rendered_paragraphs(&doc),
                [
                    r##"see <a href="#Anchor Value">[Anchor Value]</a>"##,
                    r##"see <a href="#Anchor Value">[Anchor Value]</a>"##,
                ]
            );
        }

        #[test]
        fn are_kept_as_typed_on_a_discrete_heading() {
            let doc = Parser::default().parse(concat!(
                ":name: Value\n",
                "\n",
                "[discrete]\n",
                "== Sect [[s1,Anchor {name}]]\n",
                "\n",
                "see <<s1>> and <<Anchor {name}>> and <<Anchor Value>>\n",
            ));

            assert_eq!(
                rendered_paragraphs(&doc),
                [concat!(
                    r##"see <a href="#s1">Anchor {name}</a> and "##,
                    r##"<a href="#Anchor Value">[Anchor Value]</a> and "##,
                    r##"<a href="#Anchor Value">[Anchor Value]</a>"##,
                )]
            );
        }

        #[test]
        fn still_take_the_reftext_substitutions_once() {
            let doc = Parser::default().parse(concat!(
                "== Sect [[s1,A & B]]\n",
                "\n",
                "see <<s1>>\n",
                "\n",
                "== Other [[s2,A *b* -- {name}]]\n",
                "\n",
                "see <<s2>>\n",
            ));

            assert_eq!(
                rendered_paragraphs(&doc),
                [
                    r##"see <a href="#s1">A &amp; B</a>"##,
                    r##"see <a href="#s2">A <strong>b</strong>&#8201;&#8212;&#8201;{name}</a>"##,
                ]
            );
        }

        #[test]
        fn are_explicit_for_xrefstyle() {
            let doc = Parser::default().parse(concat!(
                ":sectnums:\n",
                ":xrefstyle: full\n",
                ":name: Value\n",
                "\n",
                "== Sect [[s1,Anchor {name}]]\n",
                "\n",
                "see <<s1>>\n",
            ));

            assert_eq!(
                rendered_paragraphs(&doc),
                [r##"see <a href="#s1">Anchor {name}</a>"##]
            );
        }

        #[test]
        fn empty_or_missing_attributes_have_no_effect() {
            for (source, expected) in [
                (
                    ":name:\n\n== Sect [[s1,Anchor {name}]]\n\nsee <<s1>>\n",
                    r##"see <a href="#s1">Anchor {name}</a>"##,
                ),
                (
                    ":attribute-missing: warn\n\n== Sect [[s1,Anchor {nope}]]\n\nsee <<s1>>\n",
                    r##"see <a href="#s1">Anchor {nope}</a>"##,
                ),
                (
                    ":attribute-missing: drop-line\n\n== Sect [[s1,Anchor {nope}]]\n\nsee <<s1>>\n",
                    r##"see <a href="#s1">Anchor {nope}</a>"##,
                ),
            ] {
                let doc = Parser::default().parse(source);
                assert_eq!(rendered_paragraphs(&doc), [expected], "{source}");
                assert!(doc.warnings().next().is_none(), "{source}");
            }
        }

        #[test]
        fn are_resolved_in_the_other_reftext_forms() {
            // A block anchor above the heading, a `reftext` attribute and an
            // inline anchor in a paragraph all resolve attribute references.
            let doc = Parser::default().parse(concat!(
                ":name: Value\n",
                "\n",
                "[[b1,Block {name}]]\n",
                "== Sect\n",
                "\n",
                "see <<b1>>\n",
                "\n",
                "[reftext=\"From {name}\"]\n",
                "== Sect [[s1]]\n",
                "\n",
                "see <<s1>>\n",
                "\n",
                "Para [[i1,Inline {name}]] text.\n",
                "\n",
                "see <<i1>>\n",
            ));

            assert_eq!(
                rendered_paragraphs(&doc),
                [
                    r##"see <a href="#b1">Block Value</a>"##,
                    r##"see <a href="#s1">From Value</a>"##,
                    r##"Para <a id="i1"></a> text."##,
                    r##"see <a href="#i1">Inline Value</a>"##,
                ]
            );
        }
    }

    mod generated_ids {
        use crate::{
            blocks::{Block, BlockSelector},
            tests::prelude::*,
        };

        /// The IDs of every section in `source`, in document order, including
        /// sections nested in AsciiDoc table cells.
        fn section_ids(source: &str) -> Vec<String> {
            let doc = Parser::default().parse(source);
            doc.find_blocks(&BlockSelector::new().context("section"))
                .map(|block| block.id().unwrap_or("<none>").to_owned())
                .collect()
        }

        #[test]
        fn child_repeating_parent_title_gets_the_suffix() {
            assert_eq!(section_ids("== A\n\n=== A"), ["_a", "_a_2"]);
        }

        #[test]
        fn ids_are_assigned_in_document_order() {
            assert_eq!(
                section_ids("== A\n\n=== A\n\n==== A\n\n== A"),
                ["_a", "_a_2", "_a_3", "_a_4"]
            );
        }

        #[test]
        fn section_in_table_cell_comes_after_its_enclosing_section() {
            let doc = Parser::default().parse("== No ID\n\n|===\na|\n== No ID\n|===");
            let outer = doc.child_blocks().next().unwrap();
            assert_eq!(outer.id(), Some("_no_id"));

            // The section in the cell is the only other one, so it holds the
            // suffixed ID.
            assert!(doc.catalog().contains_id("_no_id_2"));
        }

        #[test]
        fn explicit_id_repeated_on_child_belongs_to_parent() {
            let doc = Parser::default().parse("[#a]\n== Parent\n\n[#a]\n=== Child\n\nSee <<a>>.");

            assert_eq!(
                rendered_paragraphs(&doc),
                ["See <a href=\"#a\">Parent</a>."]
            );

            let mut warnings = doc.warnings();
            let warning = warnings.next().unwrap();
            assert_eq!(warning.location.data().trim_end(), "[#a]\n=== Child");
            assert_eq!(warning.location.line(), 4);
            assert_eq!(
                warning.kind,
                WarningKind::DuplicateId { id: "a".to_owned() }
            );
            assert!(warnings.next().is_none());
        }

        #[test]
        fn child_title_can_reference_its_parent() {
            let doc = Parser::default().parse("== A\n\n=== See <<_a>>");
            let child = doc
                .find_blocks(&BlockSelector::new().context("section"))
                .nth(1)
                .unwrap();

            let Block::Section(child) = child else {
                panic!("Expected section: {child:#?}");
            };

            assert_eq!(child.id(), Some("_see_a"));
            assert_eq!(child.section_title(), "See <a href=\"#_a\">A</a>");
        }

        #[test]
        fn id_attributes_set_in_body_apply_only_to_later_sections() {
            assert_eq!(
                section_ids("== A b\n\n:idseparator: -\n:idprefix: p\n\n=== C d\n\n== E f"),
                ["_a_b", "pc-d", "pe-f"]
            );
        }

        #[test]
        fn text_between_angle_brackets_is_kept() {
            assert_eq!(
                section_ids("== Vec<T> usage\n\n== Foo <Bar> baz\n\n== List<A>\n\n== List<B>"),
                ["_vect_usage", "_foo_bar_baz", "_lista", "_listb"]
            );
        }

        #[test]
        fn character_reference_after_punctuation_is_removed_whole() {
            assert_eq!(
                section_ids(
                    "== Setup (Linux) -- Notes\n\n== Really?... Yes\n\n== The (\"`fast`\") option"
                ),
                ["_setup_linuxnotes", "_really_yes", "_the_fast_option"]
            );
        }

        #[test]
        fn long_character_references_are_removed() {
            assert_eq!(
                section_ids(
                    "== Smile &#128512; now\n\n== Smile &#x1F600; now\n\n== z &#1234567; w"
                ),
                ["_smile_now", "_smile_now_2", "_z_1234567_w"]
            );
        }

        #[test]
        fn idprefix_separator_characters_are_squeezed() {
            assert_eq!(
                section_ids(":idprefix: sec-\n\n== Hello World"),
                ["sec_hello_world"]
            );
        }

        #[test]
        fn empty_idprefix_drops_leading_separator() {
            assert_eq!(section_ids(":idprefix:\n\n== -A b"), ["a_b"]);
        }

        #[test]
        fn empty_idseparator_only_removes_spaces() {
            assert_eq!(
                section_ids(":idseparator:\n\n== Hello-World v1.2\n\n== A\n\n== A"),
                ["_hello-worldv1.2", "_a", "_a2"]
            );
        }

        #[test]
        fn idseparator_uses_its_first_character() {
            assert_eq!(
                section_ids(":idseparator: ab\n\n== A b\n\n== A b"),
                ["_ab", "_aba2"]
            );
        }

        #[test]
        fn unset_idprefix_and_idseparator_use_defaults() {
            assert_eq!(
                section_ids(":idprefix!:\n:idseparator!:\n\n== A b\n\n== A b"),
                ["_a_b", "_a_b_2"]
            );
        }

        #[test]
        fn title_without_word_characters_gets_empty_id() {
            assert_eq!(section_ids("== ???\n\n== !!!"), ["", "_2"]);
        }

        #[test]
        fn title_emptied_by_drop_line_gets_empty_id() {
            assert_eq!(
                section_ids(":attribute-missing: drop-line\n\n== Title {missing}\n\ntext"),
                [""]
            );
        }
    }

    mod numbering_enabled_in_section_body {
        use crate::{
            blocks::{BlockSelector, SectionBlock},
            tests::prelude::*,
        };

        /// The displayed number of every section in `source`, in document
        /// order (`-` for an unnumbered section).
        fn section_numbers(source: &str) -> Vec<String> {
            let doc = Parser::default().parse(source);
            doc.find_blocks(&BlockSelector::new().context("section"))
                .map(|block| {
                    let crate::blocks::Block::Section(section) = block else {
                        panic!("Expected section: {block:#?}");
                    };
                    number_of(section)
                })
                .collect()
        }

        fn number_of(section: &SectionBlock<'_>) -> String {
            section
                .section_number()
                .map_or_else(|| "-".to_owned(), |number| number.to_string())
        }

        #[test]
        fn subsection_of_unnumbered_section_has_blank_component() {
            assert_eq!(
                section_numbers("== A\n\n:sectnums:\n\n=== A1\n\n== B\n\n=== B1"),
                ["-", ".1", "1", "1.1"]
            );

            let doc = Parser::default().parse("== A\n\n:sectnums:\n\n=== A1");
            let a1 = doc
                .find_blocks(&BlockSelector::new().context("section"))
                .nth(1)
                .unwrap();
            let crate::blocks::Block::Section(a1) = a1 else {
                panic!("Expected section: {a1:#?}");
            };
            assert_eq!(a1.section_number().unwrap().components(), [0, 1]);
        }

        #[test]
        fn unnumbered_section_does_not_advance_its_siblings() {
            assert_eq!(
                section_numbers(
                    ":sectnums:\n\n== A\n\n=== A1\n\n:sectnums!:\n\n== B\n\n:sectnums:\n\n=== B1\n\n== C"
                ),
                ["1", "1.1", "-", ".1", "2"]
            );
        }
    }

    mod section_numbering {
        use crate::{blocks::Block, tests::prelude::*};

        #[test]
        fn single_section_with_sectnums() {
            let input = ":sectnums:\n\n== First Section";
            let mut parser = Parser::default();
            let document = parser.parse(input);

            if let Some(Block::Section(section)) = document.child_blocks().next() {
                let section_number = section.section_number();
                assert!(section_number.is_some());
                assert_eq!(section_number.unwrap().to_string(), "1");
                assert_eq!(section_number.unwrap().components(), [1]);
            } else {
                panic!("Expected section block");
            }
        }

        #[test]
        fn multiple_level_1_sections() {
            let input = ":sectnums:\n\n== First Section\n\n== Second Section\n\n== Third Section";
            let mut parser = Parser::default();
            let document = parser.parse(input);

            let mut sections = document.child_blocks().filter_map(|block| {
                if let Block::Section(section) = block {
                    Some(section)
                } else {
                    None
                }
            });

            let first = sections.next().unwrap();
            assert_eq!(first.section_number().unwrap().to_string(), "1");

            let second = sections.next().unwrap();
            assert_eq!(second.section_number().unwrap().to_string(), "2");

            let third = sections.next().unwrap();
            assert_eq!(third.section_number().unwrap().to_string(), "3");
        }

        #[test]
        fn nested_sections() {
            let input = ":sectnums:\n\n== Level 1\n\n=== Level 2\n\n==== Level 3";
            let document = Parser::default().parse(input);

            if let Some(Block::Section(level1)) = document.child_blocks().next() {
                assert_eq!(level1.section_number().unwrap().to_string(), "1");

                if let Some(Block::Section(level2)) = level1.child_blocks().next() {
                    assert_eq!(level2.section_number().unwrap().to_string(), "1.1");

                    if let Some(Block::Section(level3)) = level2.child_blocks().next() {
                        assert_eq!(level3.section_number().unwrap().to_string(), "1.1.1");
                    } else {
                        panic!("Expected level 3 section");
                    }
                } else {
                    panic!("Expected level 2 section");
                }
            } else {
                panic!("Expected level 1 section");
            }
        }

        #[test]
        fn mixed_section_levels() {
            let input = ":sectnums:\n\n== First\n\n=== First.One\n\n=== First.Two\n\n== Second\n\n=== Second.One";
            let document = Parser::default().parse(input);

            let mut sections = document.child_blocks().filter_map(|block| {
                if let Block::Section(section) = block {
                    Some(section)
                } else {
                    None
                }
            });

            let first = sections.next().unwrap();
            assert_eq!(first.section_number().unwrap().to_string(), "1");

            let first_one = first
                .child_blocks()
                .filter_map(|block| {
                    if let Block::Section(section) = block {
                        Some(section)
                    } else {
                        None
                    }
                })
                .next()
                .unwrap();
            assert_eq!(first_one.section_number().unwrap().to_string(), "1.1");

            let first_two = first
                .child_blocks()
                .filter_map(|block| {
                    if let Block::Section(section) = block {
                        Some(section)
                    } else {
                        None
                    }
                })
                .nth(1)
                .unwrap();
            assert_eq!(first_two.section_number().unwrap().to_string(), "1.2");

            let second = sections.next().unwrap();
            assert_eq!(second.section_number().unwrap().to_string(), "2");

            let second_one = second
                .child_blocks()
                .filter_map(|block| {
                    if let Block::Section(section) = block {
                        Some(section)
                    } else {
                        None
                    }
                })
                .next()
                .unwrap();
            assert_eq!(second_one.section_number().unwrap().to_string(), "2.1");
        }

        #[test]
        fn sectnums_disabled() {
            let input = "== First Section\n\n== Second Section";
            let mut parser = Parser::default();
            let document = parser.parse(input);

            for block in document.child_blocks() {
                if let Block::Section(section) = block {
                    assert!(section.section_number().is_none());
                }
            }
        }

        #[test]
        fn sectnums_explicitly_unset() {
            let input = ":!sectnums:\n\n== First Section\n\n== Second Section";
            let mut parser = Parser::default();
            let document = parser.parse(input);

            for block in document.child_blocks() {
                if let Block::Section(section) = block {
                    assert!(section.section_number().is_none());
                }
            }
        }

        #[test]
        fn numbered_alias_enables_numbering() {
            // `numbered` is a legacy alias for `sectnums`: setting it numbers
            // sections just as `sectnums` would, and `is_attribute_set` reports
            // the primary name, mirroring Asciidoctor.
            let input = ":numbered:\n\n== First Section\n\n== Second Section";
            let mut parser = Parser::default();
            let document = parser.parse(input);

            assert!(parser.is_attribute_set("sectnums"));

            let mut sections = document.child_blocks().filter_map(|block| {
                if let Block::Section(section) = block {
                    Some(section)
                } else {
                    None
                }
            });

            assert_eq!(
                sections
                    .next()
                    .unwrap()
                    .section_number()
                    .unwrap()
                    .to_string(),
                "1"
            );
            assert_eq!(
                sections
                    .next()
                    .unwrap()
                    .section_number()
                    .unwrap()
                    .to_string(),
                "2"
            );
        }

        #[test]
        fn numbered_alias_can_be_toggled_off_within_document() {
            // `numbered!` unsets the alias mid-document; sections after the
            // toggle are not numbered.
            let input =
                ":numbered:\n\n== Numbered\n\n:numbered!:\n\n== Unnumbered\n\n== Also Unnumbered";
            let mut parser = Parser::default();
            let document = parser.parse(input);

            let mut sections = document.child_blocks().filter_map(|block| {
                if let Block::Section(section) = block {
                    Some(section)
                } else {
                    None
                }
            });

            assert_eq!(
                sections
                    .next()
                    .unwrap()
                    .section_number()
                    .unwrap()
                    .to_string(),
                "1"
            );
            assert!(sections.next().unwrap().section_number().is_none());
            assert!(sections.next().unwrap().section_number().is_none());
        }

        #[test]
        fn deep_nesting() {
            let input = ":sectnums:\n:sectnumlevels: 5\n\n== Level 1\n\n=== Level 2\n\n==== Level 3\n\n===== Level 4\n\n====== Level 5";
            let document = Parser::default().parse(input);

            if let Some(Block::Section(l1)) = document.child_blocks().next() {
                assert_eq!(l1.section_number().unwrap().to_string(), "1");

                if let Some(Block::Section(l2)) = l1.child_blocks().next() {
                    assert_eq!(l2.section_number().unwrap().to_string(), "1.1");

                    if let Some(Block::Section(l3)) = l2.child_blocks().next() {
                        assert_eq!(l3.section_number().unwrap().to_string(), "1.1.1");

                        if let Some(Block::Section(l4)) = l3.child_blocks().next() {
                            assert_eq!(l4.section_number().unwrap().to_string(), "1.1.1.1");

                            if let Some(Block::Section(l5)) = l4.child_blocks().next() {
                                assert_eq!(l5.section_number().unwrap().to_string(), "1.1.1.1.1");
                            } else {
                                panic!("Expected level 5 section");
                            }
                        } else {
                            panic!("Expected level 4 section");
                        }
                    } else {
                        panic!("Expected level 3 section");
                    }
                } else {
                    panic!("Expected level 2 section");
                }
            } else {
                panic!("Expected level 1 section");
            }
        }

        /// Returns each section's number, in document order (`None` for an
        /// unnumbered section).
        fn section_numbers(input: &str) -> Vec<Option<String>> {
            let document = Parser::default().parse(input);

            all_sections(&document)
                .iter()
                .map(|section| section.section_number().map(ToString::to_string))
                .collect()
        }

        fn expected(numbers: &[Option<&str>]) -> Vec<Option<String>> {
            numbers.iter().map(|n| n.map(str::to_owned)).collect()
        }

        const SPECIAL_SECTIONS_DOC: &str = "[preface]\n== Preface\n\n=== Scope\n\n\
            == First\n\n=== Inner\n\n\
            [glossary]\n== Glossary\n\n\
            == Second\n\n\
            [appendix]\n== Extra\n\n=== More\n";

        #[test]
        fn bare_sectnums_skips_special_sections_issue_1488() {
            // Regression test for #1488: a bare `:sectnums:` does not number a
            // special section or anything nested in it, and neither uses up a
            // number. Appendices keep their letters.
            assert_eq!(
                section_numbers(&format!("= Title\n:sectnums:\n\n{SPECIAL_SECTIONS_DOC}")),
                expected(&[
                    None,
                    None,
                    Some("1"),
                    Some("1.1"),
                    None,
                    Some("2"),
                    Some("A"),
                    Some("A.1"),
                ])
            );
        }

        #[test]
        fn sectnums_all_numbers_special_sections_issue_1488() {
            // Regression test for #1488: `:sectnums: all` numbers special
            // sections and their subsections like any other section.
            assert_eq!(
                section_numbers(&format!(
                    "= Title\n:sectnums: all\n\n{SPECIAL_SECTIONS_DOC}"
                )),
                expected(&[
                    Some("1"),
                    Some("1.1"),
                    Some("2"),
                    Some("2.1"),
                    Some("3"),
                    Some("4"),
                    Some("A"),
                    Some("A.1"),
                ])
            );
        }

        #[test]
        fn nested_special_section_is_not_numbered() {
            // A special style on a subsection makes it special too: it and its
            // own subsections are skipped, and its next sibling carries on from
            // the last number.
            assert_eq!(
                section_numbers(
                    ":sectnums:\n\n== One\n\n=== A\n\n[glossary]\n=== Gloss\n\n==== Deep\n\n=== B\n"
                ),
                expected(&[Some("1"), Some("1.1"), None, None, Some("1.2")])
            );
        }

        #[test]
        fn section_level_style_is_not_special() {
            // A `sectN` style names a section level and is not a special
            // section, so it is numbered.
            assert_eq!(
                section_numbers(":sectnums:\n\n[sect1]\n== One\n\n== Two\n"),
                expected(&[Some("1"), Some("2")])
            );
        }

        #[test]
        fn abstract_is_special_except_in_book() {
            // `abstract` is a special section in an article ...
            assert_eq!(
                section_numbers(":sectnums:\n\n[abstract]\n== Abstract\n\n== One\n"),
                expected(&[None, Some("1")])
            );

            // ... but marks an ordinary chapter in a book.
            assert_eq!(
                section_numbers(
                    ":doctype: book\n:sectnums:\n\n[abstract]\n== Abstract\n\n== One\n"
                ),
                expected(&[Some("1"), Some("2")])
            );
        }

        #[test]
        fn discrete_heading_in_special_section_leaves_it_special() {
            // A discrete heading is not part of the section hierarchy, so the
            // subsection after it is still inside the special section.
            assert_eq!(
                section_numbers(
                    ":sectnums:\n\n[preface]\n== Preface\n\n[discrete]\n=== Aside\n\n=== Scope\n\n== One\n"
                ),
                expected(&[None, None, None, Some("1")])
            );
        }

        #[test]
        fn subsection_of_unnumbered_section_in_special_section() {
            // Inside a special section, a subsection is numbered only if its
            // parent is: `Scope` is unnumbered because `sectnums` is unset
            // there, so `Deep` stays unnumbered after it is set again.
            assert_eq!(
                section_numbers(
                    ":sectnums: all\n\n[preface]\n== Preface\n\n:sectnums!:\n\n=== Scope\n\n:sectnums: all\n\n==== Deep\n"
                ),
                expected(&[Some("1"), None, None])
            );
        }

        #[test]
        fn out_of_sequence_top_level_section_issue_1494() {
            // Regression test for #1494: a level-2 section whose parent is the
            // document is numbered as a top-level section (as Asciidoctor
            // does), not as though an implicit level-1 section `1` preceded it.
            assert_eq!(
                section_numbers("= T\n:sectnums:\n\n=== Deep\n\n=== Deep2\n"),
                expected(&[Some("1"), Some("2")])
            );

            // A level-1 section that follows is the document's next child, and
            // a subsection of the out-of-sequence section extends its number.
            assert_eq!(
                section_numbers(
                    "= T\n:sectnums:\n\n=== Deep\n\n==== Deeper\n\n== One\n\n=== Sub\n"
                ),
                expected(&[Some("1"), Some("1.1"), Some("2"), Some("2.1")])
            );
        }

        #[test]
        fn out_of_sequence_subsection_issue_1494() {
            // Regression test for #1494: a subsection that skips a heading
            // level gets one component more than its parent, and counts among
            // its siblings regardless of their heading levels.
            assert_eq!(
                section_numbers(
                    "= T\n:sectnums:\n\n== One\n\n==== Deep\n\n=== Mid\n\n==== Deeper\n\n== Two\n\n==== Skip\n"
                ),
                expected(&[
                    Some("1"),
                    Some("1.1"),
                    Some("1.2"),
                    Some("1.2.1"),
                    Some("2"),
                    Some("2.1"),
                ])
            );
        }

        #[test]
        fn out_of_sequence_appendix_subsection_issue_1494() {
            // Same in an appendix: the subsection's number extends the
            // appendix letter by one component.
            assert_eq!(
                section_numbers("= T\n:sectnums:\n\n[appendix]\n== App\n\n==== Deep\n"),
                expected(&[Some("A"), Some("A.1")])
            );
        }

        #[test]
        fn out_of_sequence_section_respects_sectnumlevels_by_level() {
            // `sectnumlevels` still compares the heading's level, not the
            // number's length: a level-2 section is not numbered under
            // `sectnumlevels: 1`, even directly under the document. It does
            // take its ordinal, though, so the next section is `2.`, as in
            // Asciidoctor.
            assert_eq!(
                section_numbers("= T\n:sectnums:\n:sectnumlevels: 1\n\n=== Deep\n\n== One\n"),
                expected(&[None, Some("2")])
            );
        }

        #[test]
        fn a_body_sectnumlevels_governs_later_sections() {
            // As in Asciidoctor, `sectnumlevels` may be set in the body, and
            // the new depth applies to every section after the entry: the
            // attribute a reference reads and the numbering agree. Unsetting
            // it brings back the default depth of 3.
            let source = ":sectnums:\n\n== A\n\n=== B\n\n:sectnumlevels: 1\n\n\
                == C\n\n=== D\n\n:sectnumlevels!:\n\n=== E\n";

            assert_eq!(
                section_numbers(source),
                expected(&[Some("1"), Some("1.1"), Some("2"), None, Some("2.2")])
            );

            let doc = Parser::default().parse(":sectnums:\n\n:sectnumlevels: 1\n\n== C\n");
            assert_eq!(doc.attribute_value("sectnumlevels").as_str(), Some("1"));
        }

        #[test]
        fn sectnumlevels_is_read_as_ruby_to_i() {
            // Asciidoctor compares a heading's level against
            // `sectnumlevels.to_i`, so the value is read as its leading integer
            // (after any leading whitespace), or 0 when it has none, and a
            // negative value is kept as it is. Only an unset attribute is the
            // default of 3. Each expected value is Asciidoctor 2.0.26's output
            // for the same input (`asciidoctor -e`).
            let numbers = |entry: &str| {
                section_numbers(&format!(
                    "= Article\n:sectnums:\n{entry}\n\n\
                     == First\n\n=== Inner\n\n==== Deep\n\n== Second\n"
                ))
            };

            // No number at any level: a negative value, an empty value, or a
            // value with no leading integer (which reads as 0).
            for entry in [
                ":sectnumlevels: -1",
                ":sectnumlevels: -5",
                ":sectnumlevels:",
                ":sectnumlevels: abc",
            ] {
                assert_eq!(
                    numbers(entry),
                    expected(&[None, None, None, None]),
                    "{entry}"
                );
            }

            // The leading integer of `2abc`, and of ` 2` (here a leading space
            // from `{sp}`, as an entry's own leading spaces are not part of
            // its value), is 2.
            for entry in [":sectnumlevels: 2abc", ":sectnumlevels: {sp}2"] {
                assert_eq!(
                    numbers(entry),
                    expected(&[Some("1"), Some("1.1"), None, Some("2")]),
                    "{entry}"
                );
            }

            assert_eq!(
                Parser::default()
                    .parse(":sectnumlevels: {sp}2\n")
                    .attribute_value("sectnumlevels")
                    .as_str(),
                Some(" 2")
            );

            // An unset attribute is the default of 3, like no entry at all.
            for entry in [":sectnumlevels!:", ""] {
                assert_eq!(
                    numbers(entry),
                    expected(&[Some("1"), Some("1.1"), Some("1.1.1"), Some("2")]),
                    "{entry:?}"
                );
            }

            // A value too large for an `i64` (Ruby's integers have no such
            // limit) still numbers every level, rather than falling back to
            // the default of 3.
            assert_eq!(
                section_numbers(
                    "= Article\n:sectnums:\n:sectnumlevels: 99999999999999999999\n\n\
                     == L1\n\n=== L2\n\n==== L3\n\n===== L4\n\n====== L5\n"
                ),
                expected(&[
                    Some("1"),
                    Some("1.1"),
                    Some("1.1.1"),
                    Some("1.1.1.1"),
                    Some("1.1.1.1.1"),
                ])
            );
        }

        #[test]
        fn a_body_sectnumlevels_is_read_as_ruby_to_i() {
            // A body entry is read the same way, and governs the sections after
            // it. Expected values are Asciidoctor 2.0.26's (`asciidoctor -e`).
            let numbers = |entry: &str| {
                section_numbers(&format!(
                    "= Article\n:sectnums:\n\n== A\n\n=== A1\n\n{entry}\n\n\
                     == B\n\n=== B1\n\n==== B11\n\n== C\n"
                ))
            };

            for entry in [
                ":sectnumlevels: -1",
                ":sectnumlevels:",
                ":sectnumlevels: abc",
            ] {
                assert_eq!(
                    numbers(entry),
                    expected(&[Some("1"), Some("1.1"), None, None, None, None]),
                    "{entry}"
                );
            }

            for entry in [":sectnumlevels: 2abc", ":sectnumlevels: {sp}2"] {
                assert_eq!(
                    numbers(entry),
                    expected(&[
                        Some("1"),
                        Some("1.1"),
                        Some("2"),
                        Some("2.1"),
                        None,
                        Some("3")
                    ]),
                    "{entry}"
                );
            }

            // A section whose heading a negative value leaves unnumbered still
            // takes its ordinal, so once a later entry raises the depth again,
            // `C` is `3`.
            assert_eq!(
                section_numbers(
                    "= Article\n:sectnums:\n\n== A\n\n:sectnumlevels: -1\n\n\
                     == B\n\n=== B1\n\n:sectnumlevels: 2\n\n== C\n\n=== C1\n"
                ),
                expected(&[Some("1"), None, None, Some("3"), Some("3.1")])
            );
        }

        #[test]
        fn an_api_sectnumlevels_is_read_as_ruby_to_i() {
            // An API-supplied value is read the same way; unlike an attribute
            // entry, it can carry a leading space itself. Expected values are
            // Asciidoctor 2.0.26's, from `Asciidoctor.convert` with
            // `attributes: { 'sectnumlevels' => value }`.
            let numbers = |value: &str| {
                let doc = Parser::default()
                    .with_intrinsic_attribute("sectnumlevels", value, ModificationContext::ApiOnly)
                    .parse("= Article\n:sectnums:\n\n== A\n\n=== A1\n");

                all_sections(&doc)
                    .iter()
                    .map(|section| section.section_number().map(ToString::to_string))
                    .collect::<Vec<_>>()
            };

            assert_eq!(numbers(" 2"), expected(&[Some("1"), Some("1.1")]));

            for value in ["-1", "", "abc"] {
                assert_eq!(numbers(value), expected(&[None, None]), "{value:?}");
            }
        }

        #[test]
        fn a_section_too_deep_for_sectnumlevels_is_still_an_ancestor_number() {
            // A section too deep for `sectnumlevels` has a number its heading
            // does not show. Once a body entry raises the depth, its
            // subsection's number includes it: Asciidoctor 2.0.26 numbers `C`
            // `1.1.1.`, not `1..1.` (which is how a component of an ancestor
            // written before `sectnums` was set reads).
            let source = ":sectnums:\n:sectnumlevels: 1\n\n== A\n\n=== B\n\n\
                :sectnumlevels: 3\n\n==== C\n\n=== B2\n";

            assert_eq!(
                section_numbers(source),
                expected(&[Some("1"), None, Some("1.1.1"), Some("1.2")])
            );
        }
    }

    #[test]
    fn impl_debug() {
        let mut parser = Parser::default();
        let mut warnings: Vec<crate::warnings::Warning<'_>> = vec![];

        let section = crate::blocks::SectionBlock::parse(
            &BlockMetadata::new("== Section Title"),
            &mut parser,
            &mut warnings,
        )
        .unwrap()
        .item;

        assert_eq!(
            format!("{section:#?}"),
            r#"SectionBlock {
    level: 1,
    section_title: Content {
        original: Span {
            data: "Section Title",
            line: 1,
            col: 4,
            offset: 3,
        },
        rendered: "Section Title",
    },
    blocks: &[],
    source: Span {
        data: "== Section Title",
        line: 1,
        col: 1,
        offset: 0,
    },
    title_source: None,
    title: None,
    anchor: None,
    anchor_reftext: None,
    attrlist: None,
    section_type: SectionType::Normal,
    section_id: Some(
        "_section_title",
    ),
    caption: None,
    section_number: None,
}"#
        );
    }

    mod section_type {
        use crate::blocks::section::SectionType;

        #[test]
        fn impl_debug() {
            let st = SectionType::Normal;
            assert_eq!(format!("{st:?}"), "SectionType::Normal");

            let st = SectionType::Appendix;
            assert_eq!(format!("{st:?}"), "SectionType::Appendix");

            let st = SectionType::Discrete;
            assert_eq!(format!("{st:?}"), "SectionType::Discrete");
        }
    }

    mod section_number {
        mod assign_next_number {
            use crate::blocks::section::SectionNumber;

            #[test]
            fn default() {
                let sn = SectionNumber::default();
                assert_eq!(sn.components(), []);
                assert_eq!(sn.to_string(), "");
                assert_eq!(
                    format!("{sn:?}"),
                    "SectionNumber { section_type: SectionType::Normal, components: &[], numerals: &[] }"
                );
            }

            #[test]
            fn level_1() {
                let mut sn = SectionNumber::default();
                sn.assign_next_number(1);
                assert_eq!(sn.components(), [1]);
                assert_eq!(sn.to_string(), "1");
                assert_eq!(
                    format!("{sn:?}"),
                    "SectionNumber { section_type: SectionType::Normal, components: &[1], numerals: &[] }"
                );
            }

            #[test]
            fn level_3() {
                let mut sn = SectionNumber::default();
                sn.assign_next_number(3);
                assert_eq!(sn.components(), [1, 1, 1]);
                assert_eq!(sn.to_string(), "1.1.1");
                assert_eq!(
                    format!("{sn:?}"),
                    "SectionNumber { section_type: SectionType::Normal, components: &[1, 1, 1], numerals: &[] }"
                );
            }

            #[test]
            fn level_3_then_1() {
                let mut sn = SectionNumber::default();
                sn.assign_next_number(3);
                sn.assign_next_number(1);
                assert_eq!(sn.components(), [2]);
                assert_eq!(sn.to_string(), "2");
                assert_eq!(
                    format!("{sn:?}"),
                    "SectionNumber { section_type: SectionType::Normal, components: &[2], numerals: &[] }"
                );
            }

            #[test]
            fn level_3_then_1_then_2() {
                let mut sn = SectionNumber::default();
                sn.assign_next_number(3);
                sn.assign_next_number(1);
                sn.assign_next_number(2);
                assert_eq!(sn.components(), [2, 1]);
                assert_eq!(sn.to_string(), "2.1");
                assert_eq!(
                    format!("{sn:?}"),
                    "SectionNumber { section_type: SectionType::Normal, components: &[2, 1], numerals: &[] }"
                );
            }
        }

        mod assign_next_number_appendix {
            use crate::blocks::{SectionType, section::SectionNumber};

            #[test]
            fn default() {
                let sn = SectionNumber {
                    section_type: SectionType::Appendix,
                    components: vec![],
                    numerals: vec![],
                    nested_appendix: None,
                };
                assert_eq!(sn.components(), []);
                assert_eq!(sn.to_string(), "");
                assert_eq!(
                    format!("{sn:?}"),
                    "SectionNumber { section_type: SectionType::Appendix, components: &[], numerals: &[] }"
                );
            }

            #[test]
            fn level_1() {
                let mut sn = SectionNumber {
                    section_type: SectionType::Appendix,
                    components: vec![],
                    numerals: vec![],
                    nested_appendix: None,
                };
                sn.assign_next_number(1);
                assert_eq!(sn.components(), [1]);
                assert_eq!(sn.to_string(), "A");
                assert_eq!(
                    format!("{sn:?}"),
                    "SectionNumber { section_type: SectionType::Appendix, components: &[1], numerals: &[] }"
                );
            }

            #[test]
            fn level_3() {
                let mut sn = SectionNumber {
                    section_type: SectionType::Appendix,
                    components: vec![],
                    numerals: vec![],
                    nested_appendix: None,
                };
                sn.assign_next_number(3);
                assert_eq!(sn.components(), [1, 1, 1]);
                assert_eq!(sn.to_string(), "A.1.1");
                assert_eq!(
                    format!("{sn:?}"),
                    "SectionNumber { section_type: SectionType::Appendix, components: &[1, 1, 1], numerals: &[] }"
                );
            }

            #[test]
            fn level_3_then_1() {
                let mut sn = SectionNumber {
                    section_type: SectionType::Appendix,
                    components: vec![],
                    numerals: vec![],
                    nested_appendix: None,
                };
                sn.assign_next_number(3);
                sn.assign_next_number(1);
                assert_eq!(sn.components(), [2]);
                assert_eq!(sn.to_string(), "B");
                assert_eq!(
                    format!("{sn:?}"),
                    "SectionNumber { section_type: SectionType::Appendix, components: &[2], numerals: &[] }"
                );
            }

            #[test]
            fn level_3_then_1_then_2() {
                let mut sn = SectionNumber {
                    section_type: SectionType::Appendix,
                    components: vec![],
                    numerals: vec![],
                    nested_appendix: None,
                };
                sn.assign_next_number(3);
                sn.assign_next_number(1);
                sn.assign_next_number(2);
                assert_eq!(sn.components(), [2, 1]);
                assert_eq!(sn.to_string(), "B.1");
                assert_eq!(
                    format!("{sn:?}"),
                    "SectionNumber { section_type: SectionType::Appendix, components: &[2, 1], numerals: &[] }"
                );
            }

            #[test]
            fn appendix_letter_overrides_first_component() {
                let mut sn = SectionNumber {
                    section_type: SectionType::Appendix,
                    components: vec![],
                    numerals: vec![Some("\u{3b2}".to_owned())],
                    nested_appendix: None,
                };
                sn.assign_next_number(1);
                sn.assign_next_number(2);
                assert_eq!(sn.components(), [1, 1]);
                assert_eq!(sn.appendix_letter(), Some("\u{3b2}"));
                assert_eq!(sn.to_string(), "\u{3b2}.1");
                assert_eq!(
                    format!("{sn:?}"),
                    "SectionNumber { section_type: SectionType::Appendix, components: &[1, 1], numerals: &[Some(\"\u{3b2}\")] }"
                );
            }
        }
    }

    mod appendix_number_attribute {
        use crate::{blocks::Block, tests::prelude::*};

        // The `appendix-number` attribute is resolved as a counter (mirroring
        // Ruby Asciidoctor), so its value is the letter *before* the first
        // appendix and each appendix advances it.

        #[test]
        fn seeds_lettering_from_the_attribute() {
            let doc = Parser::default()
                .parse(":appendix-number: M\n\n[appendix]\n== One\n\n[appendix]\n== Two\n");

            let caps: Vec<Option<&str>> = all_sections(&doc).iter().map(|s| s.caption()).collect();
            assert_eq!(caps, vec![Some("Appendix N: "), Some("Appendix O: ")]);
        }

        #[test]
        fn increments_a_numeric_value_numerically() {
            let doc = Parser::default()
                .parse(":appendix-number: 9\n\n[appendix]\n== One\n\n[appendix]\n== Two\n");

            let caps: Vec<Option<&str>> = all_sections(&doc).iter().map(|s| s.caption()).collect();
            assert_eq!(caps, vec![Some("Appendix 10: "), Some("Appendix 11: ")]);
        }

        #[test]
        fn bare_attribute_resolves_to_default_seed() {
            // A bare `:appendix-number:` takes the built-in default `@`, the
            // character before `A`, so lettering still starts at `A`.
            let doc = Parser::default()
                .parse(":appendix-number:\n\n[appendix]\n== One\n\n[appendix]\n== Two\n");

            let caps: Vec<Option<&str>> = all_sections(&doc).iter().map(|s| s.caption()).collect();
            assert_eq!(caps, vec![Some("Appendix A: "), Some("Appendix B: ")]);
        }

        #[test]
        fn letters_section_numbers_of_appendix_and_subsections() {
            let doc = Parser::default()
                .parse(":sectnums:\n:appendix-number: \u{3b1}\n\n[appendix]\n== One\n\n=== Sub\n");

            let nums: Vec<Option<String>> = all_sections(&doc)
                .iter()
                .map(|s| s.section_number().map(|n| n.to_string()))
                .collect();
            assert_eq!(
                nums,
                vec![Some("\u{3b2}".to_owned()), Some("\u{3b2}.1".to_owned())]
            );
        }

        #[test]
        fn body_reference_does_not_see_the_current_letter() {
            // Asciidoctor advances the counter while parsing but restores the
            // header attributes before converting the body, so a reference
            // inside the appendix is unresolved (#1641, item 2)...
            let doc = Parser::default().parse("[appendix]\n== One\n\nLetter {appendix-number}.\n");

            let section = first_section(&doc);
            let Some(Block::Simple(paragraph)) = section.child_blocks().next() else {
                panic!("expected a simple block");
            };
            assert_eq!(paragraph.content().rendered(), "Letter {appendix-number}.");
            assert!(!doc.is_attribute_set("appendix-number"));

            // ... or, when the document set it, reads the document's value.
            let doc = Parser::default().parse(
                ":appendix-number: C\n\n[appendix]\n== One\n\nLetter {appendix-number}.\n\n[appendix]\n== Two\n",
            );

            let sections = all_sections(&doc);
            let caps: Vec<Option<&str>> = sections.iter().map(|s| s.caption()).collect();
            assert_eq!(caps, vec![Some("Appendix D: "), Some("Appendix E: ")]);

            let Some(Block::Simple(paragraph)) =
                sections.first().and_then(|s| s.child_blocks().next())
            else {
                panic!("expected a simple block");
            };
            assert_eq!(paragraph.content().rendered(), "Letter C.");
        }

        // A section is numbered before its body is parsed, so an entry in the
        // body affects only what follows it. This is a deliberate difference
        // (issue #1775, item 1): Asciidoctor 2.0.26 numbers a section after
        // parsing its body, so the entry reaches back to the section it is
        // written in, and is used up there.
        #[test]
        fn entry_in_an_appendix_letters_the_next_one() {
            // Asciidoctor: `Appendix D`, `D.1`, `Appendix E`.
            for input in [
                ":sectnums:\n\n[appendix]\n== One\n:appendix-number: C\n\n=== Sub\n\n[appendix]\n== Two\n",
                ":sectnums:\n\n[appendix]\n== One\n\n=== Sub\n\n:appendix-number: C\n\n[appendix]\n== Two\n",
            ] {
                let doc = Parser::default().parse(input);
                let sections = all_sections(&doc);

                let caps: Vec<Option<&str>> = sections.iter().map(|s| s.caption()).collect();
                assert_eq!(caps, vec![Some("Appendix A: "), None, Some("Appendix D: ")]);

                let nums: Vec<Option<String>> = sections
                    .iter()
                    .map(|s| s.section_number().map(|n| n.to_string()))
                    .collect();
                assert_eq!(
                    nums,
                    vec![
                        Some("A".to_owned()),
                        Some("A.1".to_owned()),
                        Some("D".to_owned())
                    ]
                );
            }

            // The `appendix-caption` label is read at the same point.
            // Asciidoctor: `App A: `, `App B: `.
            let doc = Parser::default().parse(
                "[appendix]\n== One\n:appendix-caption: App\n\ntext\n\n[appendix]\n== Two\n",
            );
            let caps: Vec<Option<&str>> = all_sections(&doc).iter().map(|s| s.caption()).collect();
            assert_eq!(caps, vec![Some("Appendix A: "), Some("App B: ")]);
        }

        #[test]
        fn an_empty_appendix_caption_is_deliberately_read_as_unset() {
            // Asciidoctor gives ` A: ` for the empty label, with a stray space,
            // and `A. ` only for the unset one.
            for entry in [
                ":appendix-caption:",
                ":appendix-caption: {empty}",
                ":appendix-caption!:",
            ] {
                let doc = Parser::default().parse(&format!("{entry}\n\n[appendix]\n== One\n"));

                let caps: Vec<Option<&str>> =
                    all_sections(&doc).iter().map(|s| s.caption()).collect();
                assert_eq!(caps, vec![Some("A. ")], "{entry}");
            }
        }

        #[test]
        fn chapter_number_entry_in_a_chapter_numbers_the_next_one() {
            // Asciidoctor: `6`, `7`.
            let doc = Parser::default().parse(
                "= Book\n:doctype: book\n:sectnums:\n\n== One\n:chapter-number: 5\n\ntext\n\n== Two\n",
            );

            let nums: Vec<Option<String>> = all_sections(&doc)
                .iter()
                .map(|s| s.section_number().map(|n| n.to_string()))
                .collect();
            assert_eq!(nums, vec![Some("1".to_owned()), Some("6".to_owned())]);
        }
    }

    mod discrete_headings {
        use std::ops::Deref;

        use crate::{
            blocks::{ContentModel, metadata::BlockMetadata, section::SectionType},
            tests::prelude::*,
        };

        #[test]
        fn basic_case() {
            let mut parser = Parser::default();
            let mut warnings: Vec<crate::warnings::Warning<'_>> = vec![];

            let mi = crate::blocks::SectionBlock::parse(
                &BlockMetadata::new("[discrete]\n== Discrete Heading"),
                &mut parser,
                &mut warnings,
            )
            .unwrap();

            assert_eq!(mi.item.content_model(), ContentModel::Compound);
            assert_eq!(mi.item.raw_context().deref(), "floating_title");
            assert_eq!(mi.item.resolved_context().deref(), "floating_title");
            assert_eq!(mi.item.level(), 1);
            assert_eq!(mi.item.section_title(), "Discrete Heading");
            assert_eq!(mi.item.section_type(), SectionType::Discrete);
            assert!(mi.item.child_blocks().next().is_none());
            assert_eq!(mi.item.substitution_group(), SubstitutionGroup::Normal);
            assert!(mi.item.title().is_none());
            assert!(mi.item.anchor().is_none());
            assert!(mi.item.attrlist().is_some());
            assert_eq!(mi.item.section_number(), None);
            assert!(warnings.is_empty());

            assert_eq!(
                mi.item.section_title_source(),
                Span {
                    data: "Discrete Heading",
                    line: 2,
                    col: 4,
                    offset: 14,
                }
            );

            assert_eq!(
                mi.item.span(),
                Span {
                    data: "[discrete]\n== Discrete Heading",
                    line: 1,
                    col: 1,
                    offset: 0,
                }
            );

            assert_eq!(
                mi.after,
                Span {
                    data: "",
                    line: 2,
                    col: 20,
                    offset: 30,
                }
            );
        }

        #[test]
        fn float_style() {
            let mut parser = Parser::default();
            let mut warnings: Vec<crate::warnings::Warning<'_>> = vec![];

            let mi = crate::blocks::SectionBlock::parse(
                &BlockMetadata::new("[float]\n== Floating Heading"),
                &mut parser,
                &mut warnings,
            )
            .unwrap();

            assert_eq!(mi.item.level(), 1);
            assert_eq!(mi.item.section_title(), "Floating Heading");
            assert_eq!(mi.item.section_type(), SectionType::Discrete);
            assert!(mi.item.child_blocks().next().is_none());
            assert!(warnings.is_empty());
        }

        #[test]
        fn has_no_child_blocks() {
            let mut parser = Parser::default();
            let mut warnings: Vec<crate::warnings::Warning<'_>> = vec![];

            let mi = crate::blocks::SectionBlock::parse(
                &BlockMetadata::new("[discrete]\n== Discrete Heading\n\nThis is a paragraph."),
                &mut parser,
                &mut warnings,
            )
            .unwrap();

            assert_eq!(mi.item.level(), 1);
            assert_eq!(mi.item.section_title(), "Discrete Heading");
            assert_eq!(mi.item.section_type(), SectionType::Discrete);

            // Discrete headings should have no nested blocks.
            assert!(mi.item.child_blocks().next().is_none());

            // The paragraph should be left unparsed.
            assert_eq!(
                mi.after,
                Span {
                    data: "This is a paragraph.",
                    line: 4,
                    col: 1,
                    offset: 32,
                }
            );

            assert!(warnings.is_empty());
        }

        #[test]
        fn not_in_section_hierarchy() {
            let input = "== Section 1\n\n[discrete]\n=== Discrete\n\n=== Section 1.1";
            let mut parser = Parser::default();
            let document = parser.parse(input);

            let mut blocks = document.child_blocks();

            // First should be "Section 1".
            if let Some(crate::blocks::Block::Section(section)) = blocks.next() {
                assert_eq!(section.section_title(), "Section 1");
                assert_eq!(section.level(), 1);
                assert_eq!(section.section_type(), SectionType::Normal);

                let mut children = section.child_blocks();

                // First child should be the discrete heading.
                if let Some(crate::blocks::Block::Section(discrete)) = children.next() {
                    assert_eq!(discrete.section_title(), "Discrete");
                    assert_eq!(discrete.level(), 2);
                    assert_eq!(discrete.section_type(), SectionType::Discrete);
                    assert!(discrete.child_blocks().next().is_none());
                } else {
                    panic!("Expected discrete heading block");
                }

                // Second child should be "Section 1.1".
                if let Some(crate::blocks::Block::Section(subsection)) = children.next() {
                    assert_eq!(subsection.section_title(), "Section 1.1");
                    assert_eq!(subsection.level(), 2);
                    assert_eq!(subsection.section_type(), SectionType::Normal);
                } else {
                    panic!("Expected subsection block");
                }
            } else {
                panic!("Expected section block");
            }
        }

        #[test]
        fn has_auto_id() {
            let input = "[discrete]\n== Discrete Heading";
            let mut parser = Parser::default();
            let document = parser.parse(input);

            if let Some(crate::blocks::Block::Section(section)) = document.child_blocks().next() {
                // Discrete headings should generate auto IDs.
                assert_eq!(section.id(), Some("_discrete_heading"));
            } else {
                panic!("Expected section block");
            }
        }

        #[test]
        fn with_manual_id() {
            let input = "[discrete#my-id]\n== Discrete Heading";
            let mut parser = Parser::default();
            let document = parser.parse(input);

            if let Some(crate::blocks::Block::Section(section)) = document.child_blocks().next() {
                // Manual IDs should still work with discrete headings.
                assert_eq!(section.id(), Some("my-id"));
            } else {
                panic!("Expected section block");
            }
        }

        #[test]
        fn no_section_number() {
            let input = ":sectnums:\n\n== Section 1\n\n[discrete]\n=== Discrete\n\n=== Section 1.1";
            let mut parser = Parser::default();
            let document = parser.parse(input);

            let mut blocks = document.child_blocks();

            if let Some(crate::blocks::Block::Section(section)) = blocks.next() {
                assert_eq!(section.section_title(), "Section 1");
                assert!(section.section_number().is_some());

                let mut children = section.child_blocks();

                // Discrete heading should not have a section number.
                if let Some(crate::blocks::Block::Section(discrete)) = children.next() {
                    assert_eq!(discrete.section_title(), "Discrete");
                    assert_eq!(discrete.section_number(), None);
                } else {
                    panic!("Expected discrete heading block");
                }

                // Regular subsection should have a section number.
                if let Some(crate::blocks::Block::Section(subsection)) = children.next() {
                    assert_eq!(subsection.section_title(), "Section 1.1");
                    assert!(subsection.section_number().is_some());
                } else {
                    panic!("Expected subsection block");
                }
            } else {
                panic!("Expected section block");
            }
        }

        #[test]
        fn title_can_have_markup() {
            let mut parser = Parser::default();
            let mut warnings: Vec<crate::warnings::Warning<'_>> = vec![];

            let mi = crate::blocks::SectionBlock::parse(
                &BlockMetadata::new("[discrete]\n== Discrete with *bold* text"),
                &mut parser,
                &mut warnings,
            )
            .unwrap();

            assert_eq!(
                mi.item.section_title(),
                "Discrete with <strong>bold</strong> text"
            );
            assert_eq!(mi.item.section_type(), SectionType::Discrete);
            assert!(warnings.is_empty());
        }

        #[test]
        fn level_0() {
            // A `[discrete]`/`[float]` style makes a level-0 (`=`) heading a
            // discrete floating title rather than the (rejected) document
            // title, so it parses to a level-0 discrete section
            // with no warning.
            let mut parser = Parser::default();
            let mut warnings: Vec<crate::warnings::Warning<'_>> = vec![];

            let mi = crate::blocks::SectionBlock::parse(
                &BlockMetadata::new("[discrete]\n= Level 0 Discrete"),
                &mut parser,
                &mut warnings,
            )
            .unwrap();

            assert_eq!(mi.item.level(), 0);
            assert_eq!(mi.item.section_title(), "Level 0 Discrete");
            assert_eq!(mi.item.section_type(), SectionType::Discrete);
            assert!(warnings.is_empty());
        }

        #[test]
        fn level_2() {
            let mut parser = Parser::default();
            let mut warnings: Vec<crate::warnings::Warning<'_>> = vec![];

            let mi = crate::blocks::SectionBlock::parse(
                &BlockMetadata::new("[discrete]\n=== Level 2 Discrete"),
                &mut parser,
                &mut warnings,
            )
            .unwrap();

            assert_eq!(mi.item.level(), 2);
            assert_eq!(mi.item.section_title(), "Level 2 Discrete");
            assert_eq!(mi.item.section_type(), SectionType::Discrete);
            assert!(warnings.is_empty());
        }

        #[test]
        fn level_5() {
            let mut parser = Parser::default();
            let mut warnings: Vec<crate::warnings::Warning<'_>> = vec![];

            let mi = crate::blocks::SectionBlock::parse(
                &BlockMetadata::new("[discrete]\n====== Level 5 Discrete"),
                &mut parser,
                &mut warnings,
            )
            .unwrap();

            assert_eq!(mi.item.level(), 5);
            assert_eq!(mi.item.section_title(), "Level 5 Discrete");
            assert_eq!(mi.item.section_type(), SectionType::Discrete);
            assert!(warnings.is_empty());
        }

        #[test]
        fn markdown_style() {
            let mut parser = Parser::default();
            let mut warnings: Vec<crate::warnings::Warning<'_>> = vec![];

            let mi = crate::blocks::SectionBlock::parse(
                &BlockMetadata::new("[discrete]\n## Discrete Heading"),
                &mut parser,
                &mut warnings,
            )
            .unwrap();

            assert_eq!(mi.item.level(), 1);
            assert_eq!(mi.item.section_title(), "Discrete Heading");
            assert_eq!(mi.item.section_type(), SectionType::Discrete);
            assert!(warnings.is_empty());
        }

        #[test]
        fn with_block_title() {
            let mut parser = Parser::default();
            let mut warnings: Vec<crate::warnings::Warning<'_>> = vec![];

            let mi = crate::blocks::SectionBlock::parse(
                &BlockMetadata::new(".Block Title\n[discrete]\n== Discrete Heading"),
                &mut parser,
                &mut warnings,
            )
            .unwrap();

            assert_eq!(mi.item.level(), 1);
            assert_eq!(mi.item.section_title(), "Discrete Heading");
            assert_eq!(mi.item.section_type(), SectionType::Discrete);
            assert_eq!(mi.item.title(), Some("Block Title"));
            assert!(warnings.is_empty());
        }

        #[test]
        fn with_anchor() {
            let mut parser = Parser::default();
            let mut warnings: Vec<crate::warnings::Warning<'_>> = vec![];

            let mi = crate::blocks::SectionBlock::parse(
                &BlockMetadata::new("[[my_anchor]]\n[discrete]\n== Discrete Heading"),
                &mut parser,
                &mut warnings,
            )
            .unwrap();

            assert_eq!(mi.item.level(), 1);
            assert_eq!(mi.item.section_title(), "Discrete Heading");
            assert_eq!(mi.item.section_type(), SectionType::Discrete);
            assert_eq!(mi.item.id(), Some("my_anchor"));
            assert!(warnings.is_empty());
        }

        #[test]
        fn doesnt_include_subsequent_blocks() {
            let mut parser = Parser::default();
            let mut warnings: Vec<crate::warnings::Warning<'_>> = vec![];

            let mi = crate::blocks::SectionBlock::parse(
                &BlockMetadata::new(
                    "[discrete]\n== Discrete Heading\n\nparagraph\n\n== Next Section",
                ),
                &mut parser,
                &mut warnings,
            )
            .unwrap();

            assert_eq!(mi.item.level(), 1);
            assert_eq!(mi.item.section_title(), "Discrete Heading");
            assert_eq!(mi.item.section_type(), SectionType::Discrete);

            // Should have no child blocks.
            assert!(mi.item.child_blocks().next().is_none());

            // The paragraph and next section should be unparsed.
            assert!(mi.after.data().contains("paragraph"));
            assert!(mi.after.data().contains("== Next Section"));

            assert!(warnings.is_empty());
        }
    }

    /// A section with the `appendix` style below level 1 (#1835).
    mod nested_appendix {
        use crate::{
            Parser,
            blocks::{Block, BlockSelector, FindBlocks, IsBlock, SectionType},
            tests::prelude::rendered_paragraphs,
        };

        /// The caption, number and type of each section, in document order.
        fn sections(source: &str) -> Vec<(Option<String>, Option<String>, SectionType)> {
            let doc = Parser::default().parse(source);

            doc.find_blocks(&BlockSelector::new().context("section"))
                .map(|block| {
                    let Block::Section(section) = block else {
                        panic!("expected a section: {block:#?}");
                    };

                    (
                        section.caption().map(str::to_owned),
                        section.section_number().map(ToString::to_string),
                        section.section_type(),
                    )
                })
                .collect()
        }

        fn section(
            caption: Option<&str>,
            number: Option<&str>,
            section_type: SectionType,
        ) -> (Option<String>, Option<String>, SectionType) {
            (
                caption.map(str::to_owned),
                number.map(str::to_owned),
                section_type,
            )
        }

        #[test]
        fn has_a_caption() {
            assert_eq!(
                sections("== One\n\n[appendix]\n=== A\n\n=== Sub\n\n[appendix]\n=== B"),
                [
                    section(None, None, SectionType::Normal),
                    section(Some("Appendix A: "), None, SectionType::Appendix),
                    section(None, None, SectionType::Normal),
                    section(Some("Appendix B: "), None, SectionType::Appendix),
                ]
            );
        }

        #[test]
        fn is_deliberately_lettered_after_the_appendix_it_is_in() {
            // Asciidoctor letters a section once it has parsed the section's
            // body, so the nested appendix would be A and the outer one B.
            assert_eq!(
                sections("[appendix]\n== Outer\n\n[appendix]\n=== Inner"),
                [
                    section(Some("Appendix A: "), None, SectionType::Appendix),
                    section(Some("Appendix B: "), None, SectionType::Appendix),
                ]
            );
        }

        #[test]
        fn number_has_the_letter() {
            let doc = Parser::default().parse(concat!(
                ":sectnums:\n\n== One\n\n[appendix]\n=== Nested\n\n==== Deep\n\n=== Sub\n\n",
                "[appendix]\n== Top\n\n[appendix]\n=== Nested in top\n\n=== In top"
            ));

            let letters: Vec<_> = doc
                .descendant_blocks()
                .map(|block| {
                    let Block::Section(section) = block else {
                        panic!("expected a section: {block:#?}");
                    };

                    let number = section.section_number().unwrap();
                    let letter = number.appendix_letter().unwrap_or_default();
                    format!("{number} {letter}")
                })
                .collect();

            assert_eq!(
                letters,
                ["1 ", "1.A A", "1.A.1 A", "1.1 ", "B B", "B.C C", "B.1 B"]
            );
        }

        #[test]
        fn extends_the_number_of_its_parent() {
            assert_eq!(
                sections(concat!(
                    ":sectnums:\n\n== One\n\n=== Sub\n\n",
                    "[appendix]\n=== Nested\n\n==== Deep\n\n",
                    "=== Sub 2\n\n",
                    "[appendix]\n== Top\n\n=== In top\n\n",
                    "[appendix]\n=== Nested in top\n\n=== In top 2\n\n",
                    "[appendix]\n== Last"
                )),
                [
                    section(None, Some("1"), SectionType::Normal),
                    section(None, Some("1.1"), SectionType::Normal),
                    section(Some("Appendix A: "), Some("1.A"), SectionType::Appendix),
                    section(None, Some("1.A.1"), SectionType::Normal),
                    // The appendix takes no number from its siblings.
                    section(None, Some("1.2"), SectionType::Normal),
                    // Letters follow the order of the document. Asciidoctor
                    // letters an appendix after those nested in it.
                    section(Some("Appendix B: "), Some("B"), SectionType::Appendix),
                    section(None, Some("B.1"), SectionType::Appendix),
                    section(Some("Appendix C: "), Some("B.C"), SectionType::Appendix),
                    section(None, Some("B.2"), SectionType::Appendix),
                    section(Some("Appendix D: "), Some("D"), SectionType::Appendix),
                ]
            );
        }

        #[test]
        fn directly_in_the_document() {
            assert_eq!(
                sections(":sectnums:\n\n[appendix]\n=== A\n\n==== Deep"),
                [
                    section(Some("Appendix A: "), Some("A"), SectionType::Appendix),
                    section(None, Some("A.1"), SectionType::Normal),
                ]
            );
        }

        #[test]
        fn is_referred_to_as_an_appendix() {
            assert_eq!(
                rendered_paragraphs(&Parser::default().parse(concat!(
                    ":sectnums:\n:xrefstyle: full\n\n",
                    "== One\n\n[appendix#a]\n=== Nested\n\nSee <<a>>."
                ))),
                [r##"See <a href="#a">Appendix 1.A, <em>Nested</em></a>."##]
            );
        }
    }

    /// The level of a section directly in the document.
    #[test]
    fn a_section_below_level_1_directly_in_the_document_is_out_of_sequence() {
        let skipped = |source: &str| -> Vec<usize> {
            Parser::default()
                .parse(source)
                .warnings()
                .map(|warning| warning.location.line())
                .collect()
        };

        assert_eq!(skipped("= Title\n\n=== Two"), [3]);
        assert_eq!(skipped("para\n\n=== Two"), [3]);
        assert_eq!(skipped("para\n\n==== Three\n\n=== Two\n\n== One"), [3, 5]);
        assert_eq!(skipped("[discrete]\n=== Heading\n\n=== Two"), [4]);
        assert_eq!(skipped("para\n\n[discrete]\n=== Heading\n\n== One"), []);

        // A document that begins with a section is a fragment.
        assert_eq!(skipped("=== Two\n\n== One"), []);
        assert_eq!(skipped("// comment\n\n=== Two"), []);
        assert_eq!(skipped("\n\n:a: b\n\n:c: d\n\n=== Two"), []);
    }
}
