use std::collections::HashMap;

use crate::{
    HasSpan, Parser, Span,
    attributes::{Attrlist, AttrlistContext},
    blocks::metadata::{block_title_text, is_block_attrlist_body},
    content::{
        Content, SubstitutionGroup, SubstitutionStep, apply_reftext_subs, inline_builder,
        sanitize_title, substitute_attributes_in_reftext,
    },
    document::{
        Attribute, Author, AuthorAttributeText, AuthorLine, InterpretedValue, RefType,
        RevisionLine, is_attribute_entry_pass_macro, is_author_attribute, set_author_metadata,
        set_author_metadata_with,
        title_freeze::{self, RecomputableDocumentTitle, RecomputableTitle, Resolution},
        title_refs::DocumentReference,
    },
    inlines::InlineNode,
    internal::{debug::DebugSliceReference, opaque_iter::opaque_slice_iter},
    parser::{DeferredWarning, InlineRenderer, ReferenceWarnings, remap_attr_name},
    span::MatchedItem,
    strings::CowStr,
    warnings::{MatchAndWarnings, Warning, WarningKind},
};

opaque_slice_iter! {
    /// An iterator over the document attributes declared in a [`Header`],
    /// returned by [`Header::attributes`].
    pub struct HeaderAttributes<'a> yielding Attribute<'a>;
}

opaque_slice_iter! {
    /// An iterator over the comment lines in a [`Header`], returned by
    /// [`Header::comments`].
    pub struct Comments<'a> yielding Span<'a>;
}

/// What a document title that holds a cross-reference keeps, so that
/// resolving the reference can bring the values derived from the title up to
/// date (see [`Header::install_resolved_title`]).
#[derive(Clone, Debug, Eq, PartialEq)]
struct ResolvableTitle {
    /// The subtitle separator the title was partitioned at, with its space.
    separator: String,

    /// Whether [`Header::doctitle`] is the title, which it is unless a
    /// `title` attribute entry overrides it.
    doctitle_follows_title: bool,

    /// What a reference to the document that shows the title is recognized
    /// by.
    reference: DocumentReference,
}

/// An AsciiDoc document may begin with a document header. The document header
/// encapsulates the document title, author and revision information,
/// document-wide attributes, and other document metadata.
#[derive(Clone, Eq, PartialEq)]
pub struct Header<'src> {
    title_source: Option<Span<'src>>,

    /// The document title, held as one value so its text and inline tree
    /// cannot disagree, the way a block holds its title as [`Content`].
    ///
    /// It is built from the `= Title` line or, when the `doctitle` attribute
    /// supplies the title instead, from that attribute's value.
    title: Option<Content<'src>>,
    doctitle: Option<String>,
    main_title: Option<String>,
    subtitle: Option<String>,
    resolvable_title: Option<ResolvableTitle>,
    id: Option<String>,
    roles: Vec<String>,
    attributes: Vec<Attribute<'src>>,
    author_line: Option<AuthorLine<'src>>,
    authors: Vec<Author>,
    revision_line: Option<RevisionLine<'src>>,
    comments: Vec<Span<'src>>,
    source: Span<'src>,
}

impl<'src> Header<'src> {
    pub(crate) fn parse(
        source: Span<'src>,
        parser: &mut Parser,
    ) -> MatchAndWarnings<'src, MatchedItem<'src, Self>> {
        Self::parse_part(source, parser, HeaderPart::Whole)
    }

    /// Reads the lines of the header that begins `source` as [`parse`] does,
    /// assigning to `parser` what each line assigns as it is read, but stops
    /// short of what the end of the header derives: the authors that its
    /// attribute entries name, the `authorcount` of a header without an author
    /// line, and the document title's final form. Returns whether the header
    /// has a title line.
    ///
    /// This is the state of the attributes partway through a header, where
    /// `source` stops: what the preprocessor's conditionals see there (see
    /// `preprocessor::HeaderTracker`).
    ///
    /// [`parse`]: Self::parse
    pub(crate) fn read_lines(source: Span<'src>, parser: &mut Parser) -> bool {
        Self::parse_part(source, parser, HeaderPart::Lines)
            .item
            .item
            .title_source
            .is_some()
    }

    fn parse_part(
        mut source: Span<'src>,
        parser: &mut Parser,
        part: HeaderPart,
    ) -> MatchAndWarnings<'src, MatchedItem<'src, Self>> {
        let original_source = source.discard_empty_lines();

        let mut title_source: Option<Span<'src>> = None;
        let mut title_content: Option<Content<'src>> = None;
        let mut title: Option<String> = None;

        // State that mirrors Asciidoctor's `parse_document_header` doctitle
        // handling: whether an implicit `= Title` line was seen, the eager
        // (at-title-line) substitution stored in the `doctitle` attribute, and
        // whether a `:doctitle:` attribute entry appeared below the title (a
        // candidate to override the section title).
        let mut saw_implicit_title = false;
        let mut implicit_overridden_from_above = false;
        let mut implicit_doctitle_str: Option<String> = None;
        let mut doctitle_entry_after_title = false;

        let mut id: Option<String> = None;
        let mut roles: Vec<String> = vec![];
        let mut attributes: Vec<Attribute> = vec![];

        // The block metadata of the run above the title, read so far. It is
        // the document's once the title has been taken (see the title line
        // below).
        let mut run_metadata = DocumentMetadata::default();

        // The positions in `attributes` of the `:doctitle:` entries that
        // stored their value: the only places a title that the attribute
        // supplies can have been written. An entry that a lock rejected wrote
        // nothing, even when its value is the same text.
        let mut stored_doctitle_entries: Vec<usize> = vec![];
        let mut author_line: Option<AuthorLine<'src>> = None;
        let mut author_entry: Option<AuthorEntry> = None;
        // What the last header line to assign each author attribute gave it, by
        // the name the attribute is stored under.
        let mut author_texts: HashMap<String, AuthorAttributeText> = HashMap::new();
        let mut implicit = ImplicitAuthorValues {
            author: None,
            authors: None,
            authorinitials: InterpretedValue::Unset,
        };

        let mut revision_line: Option<RevisionLine<'src>> = None;
        let mut comments: Vec<Span<'src>> = vec![];
        let mut warnings: Vec<Warning<'src>> = vec![];

        // What the run of lines above the document title leads to (see
        // [`LeadingRun`]), once a line of the run has needed to know. The
        // look-ahead that finds it passes over every later line of the run, so
        // it is made once, for the first line that needs it, and not again for
        // each line after it; that keeps a long run linear.
        let mut leading_run: Option<LeadingRun> = None;

        // Aside from the title line, items can appear in almost any order.
        while !source.is_empty() {
            let line_mi = source.take_normalized_line();
            let line = line_mi.item;

            // A blank line after the title ends the header.
            if line.is_empty() {
                if title.is_some() {
                    break;
                }
                source = line_mi.after;
            } else if line.starts_with("//") && !line.starts_with("///") {
                comments.push(line);
                source = line_mi.after;
            } else if let Some((after, terminated)) = skip_block_comment(line, line_mi.after)
                && (title.is_some()
                    || leading_run
                        .get_or_insert_with(|| LeadingRun::scan(source, parser))
                        .ends_in_title_line())
            {
                // Once a title has been seen, a `////` block comment delimiter
                // opens a comment block within the header. Skip every line
                // through the matching closing delimiter (or to the end of the
                // input if the block is never closed), retaining the whole
                // block as a single comment so it is not
                // mistaken for the author or revision line.
                // Blank lines inside the block do not terminate
                // the header.
                //
                // A comment block *above* the title (a license notice at the
                // top of the file, say) is skipped the same way, as
                // Asciidoctor's `parse_block_metadata_lines` does before it
                // looks for the document title, but only when a title line
                // does follow it (see [`LeadingRun`]). Otherwise the block is
                // left for the block parser, which retains it as a body-level
                // comment block.
                comments.push(source.trim_remainder(after).trim_trailing_line_end());

                // An unterminated comment block swallows the rest of the header
                // (any following attribute entries are never applied), so warn
                // as Asciidoctor does, anchoring the warning at the opening
                // delimiter. This mirrors the body-level comment block path,
                // which reports the same `UnterminatedDelimitedBlock` warning.
                if !terminated {
                    warnings.push(Warning::new(line, WarningKind::UnterminatedDelimitedBlock));
                }

                source = after;
            } else if line.starts_with(':')
                && let marked = Attribute::marked_author_value(source, parser)
                && let Some(attr) = Attribute::parse(source, parser)
            {
                // The name the entry's attribute is stored under, which is how
                // an entry names it: `:Author Initials:` is an entry for
                // `authorinitials`. The entries singled out below are
                // recognized by it, as in Asciidoctor, which acts on the
                // stored attributes alone.
                let stored_name = remap_attr_name(attr.item.name().data());

                // What an entry for an author attribute says, in a form that
                // still tells an escaped character from an `&amp;` written as
                // such, which the stored attribute does not.
                let author_text = attr
                    .item
                    .value()
                    .as_str()
                    .filter(|_| is_author_attribute(&stored_name))
                    .map(|value| AuthorAttributeText::new(value, marked, parser));

                // An `:author:` entry names the document's one author. The
                // author is parsed here, but nothing is derived from it yet:
                // as in Asciidoctor (`parse_header_metadata`), the name
                // parts, the initials and the email follow from the entry
                // that is still in effect once the whole header has been
                // read (see [`resolve_authors`]). So an entry that is unset
                // or replaced further down leaves nothing behind, an
                // explicit `:firstname:` (say) gives way to the entry
                // wherever it stands, and no later header line sees a value
                // the finished header may not have.
                //
                // The `author` attribute itself keeps the entry's substituted
                // value for the rest of the header, so a later header line
                // that refers to `{author}` sees the value as it was written.
                // The name that is rebuilt from the partitioned parts takes
                // its place along with the name parts, once the header has
                // been read, and only if the entry then names the document's
                // author: an entry above an author line never does.
                //
                // Asciidoctor runs an attribute-entry value through the
                // substitution pipeline *before* partitioning it into name
                // parts (`process_authors`, `names_only`). When
                // that substitution produced inline HTML — for
                // example a `pass:[…]` macro whose
                // content resolves to a link and inline formatting — the
                // rendered markup is stripped before
                // partitioning so it does not leak into
                // `firstname`/`middlename`/`lastname`, while the `author` value
                // keeps the rendered markup. The same goes for markup that
                // comes from an attribute reference (see
                // `Author::parse_from_entry`).
                //
                // It is parsed before the entry is stored, since a reference to
                // `{author}` in it reads the value that the entry replaces.
                let mut named_author: Option<AuthorEntry> = None;

                if stored_name == "author"
                    && let Some(raw) = attr.item.joined_raw_value()
                    && let Some(text) = &author_text
                    && let Some(author) = Author::parse_from_entry(&raw, text, parser)
                {
                    // The reconstructed name replaces the stored `author`
                    // value when the value was partitioned rather than
                    // kept verbatim. This condenses repeated interior
                    // whitespace and turns the underscores that join a
                    // compound name into spaces, matching Asciidoctor. A
                    // resolved whole-value `pass:[…]` macro is
                    // partitioned from its substituted value, so the
                    // reconstructed name (the rendered markup with
                    // name-joiner underscores turned to spaces) replaces
                    // the stored value. The exception is a value that
                    // carries an inline email (`<…>`): the rebuilt name
                    // would lack it, so such a value keeps the substituted
                    // entry value.
                    let rebuilds_value = is_attribute_entry_pass_macro(&raw)
                        || !raw.contains('<')
                        || author.email().is_none();

                    named_author = Some(AuthorEntry {
                        author,
                        value: text.value().to_owned(),
                        rebuilds_value,
                        // An email that the API set and locked outranks
                        // one in the entry, as it does one on the author
                        // line.
                        email_superseded: parser.attribute_is_locked("email")
                            && parser.is_attribute_set("email"),
                    });
                } else if stored_name == "email"
                    && let Some(entry) = author_entry.as_mut()
                {
                    // An `:email:` entry below the `:author:` entry has the
                    // last word on `email`, whether it sets or unsets it.
                    entry.email_superseded = true;
                }

                let stored = parser.set_attribute_from_header(&attr.item, &mut warnings);

                // An entry that is rejected, because the API or (in an AsciiDoc
                // table cell) the enclosing document has locked `author`, names
                // no author, so no name part follows from it either. One that
                // unsets `author`, or sets it to nothing, names no author
                // either, but takes the place of the entry above it all the
                // same.
                if stored && stored_name == "author" {
                    author_entry = named_author;
                }

                if stored {
                    // The attribute may hold less than the entry says (see
                    // `max-attribute-value-size`).
                    match author_text.zip(attribute_string(parser, &stored_name)) {
                        Some((text, value)) => author_texts
                            .insert(stored_name.to_string(), text.cut_to(value.len(), parser)),
                        None => author_texts.remove(&*stored_name),
                    };
                }

                // A `:doctitle:` entry below the document title is a candidate
                // to override the implicit section title
                // (resolved after the header is fully parsed;
                // see below).
                if title.is_some() && stored_name == "doctitle" {
                    doctitle_entry_after_title = true;
                }

                if stored && stored_name == "doctitle" {
                    stored_doctitle_entries.push(attributes.len());
                }

                attributes.push(attr.item);
                source = attr.after;
            } else if title.is_none()
                && line.starts_with('[')
                && *leading_run.get_or_insert_with(|| LeadingRun::scan(source, parser))
                    == LeadingRun::Title
            {
                // The run ends in the document title, so this line, which the
                // run's look-ahead passed over, is a document metadata line.
                //
                // The line is only intercepted when a document title follows
                // the run of lines it begins or stands in (see
                // [`LeadingRun`]): further block attribute lines, each read on
                // its own pass through this loop, and the blank lines,
                // comments and attribute entries between them, mirroring
                // Asciidoctor's `parse_block_metadata_lines`. Otherwise it is
                // block metadata for the body (e.g. a table's `separator`) and
                // is left for the block parser: the line falls through to the
                // end of the header below. So does a block title (`.Title`)
                // above the document title, which demotes it (see
                // [`LeadingRun::DemotedTitle`]).
                //
                // The line is parsed here, where it stands, so an attribute
                // reference in it resolves against the entries above it, and a
                // `{counter:…}` in it advances before one in an entry below.
                // What it assigns waits for the title line, though (see
                // there).
                let (metadata, metadata_warnings) = parse_document_metadata(line, parser);
                warnings.extend(metadata_warnings);
                run_metadata.absorb(metadata);
                source = line_mi.after;
            } else if title.is_none()
                && let Some((marker, count)) = document_title_marker(line, parser.level_offset())
            {
                // Strip an optional symmetric close (a trailing ` ==` or ` ##`
                // matching the opening marker run), mirroring section titles.
                let title_span = crate::blocks::strip_symmetric_title_close(
                    line.discard(count).discard_whitespace(),
                    marker,
                    count,
                );

                // The block metadata of the run above the title is now the
                // document's (see the end of this branch).
                let metadata = std::mem::take(&mut run_metadata);

                // An anchor at the end of the title (`= Title [[id]]`) is
                // removed from it and becomes the document ID, unless a block
                // attribute line above the title supplies one. As in
                // Asciidoctor, the anchor's reftext (if any) is ignored.
                let (title_span, embedded_id, _) =
                    crate::blocks::match_embedded_section_anchor(title_span);

                id = metadata.id.or_else(|| embedded_id.map(str::to_owned));

                saw_implicit_title = true;

                title_source = Some(title_span);

                // A `doctitle` attribute already set above the title — via a
                // `:doctitle:` entry or the API — overrides the implicit title:
                // the implicit text is discarded, the existing doctitle stands
                // as the document title, and the `doctitle` attribute is left
                // untouched. Otherwise the implicit title is
                // substituted now (so `{doctitle}` references below resolve to
                // it) and recorded as the baseline for a later override check.
                if let InterpretedValue::Value(existing) = &*parser.attribute_value("doctitle")
                    && !existing.is_empty()
                {
                    implicit_overridden_from_above = true;
                    implicit_doctitle_str = Some(existing.clone());
                    title = Some(existing.clone());
                } else {
                    // The `doctitle` attribute holds the title with only the
                    // header substitutions applied, as Asciidoctor stores it
                    // (`{doctitle}` keeps `*bold*` as typed); the section
                    // title is the fully substituted one.
                    //
                    // As in Asciidoctor, the attribute already holds the
                    // title line's text, with its references as they are
                    // written, when those references are resolved. So one to
                    // `{doctitle}` resolves to that text: `= T {doctitle}`
                    // gives `T T {doctitle}`.
                    if title_span.contains('{') {
                        let as_written = doctitle_attribute_value(
                            title_span,
                            &SubstitutionGroup::Custom(vec![SubstitutionStep::SpecialCharacters]),
                            parser,
                        );
                        parser.assign_doctitle(InterpretedValue::Value(as_written));
                    }

                    let doctitle_attr =
                        doctitle_attribute_value(title_span, &SubstitutionGroup::Header, parser);

                    // The section title is not built here, but once the
                    // header has been read (see "Finalize the document
                    // (section) title" below), and not at all when a
                    // `:doctitle:` entry further down replaces it. Asciidoctor
                    // keeps the title line's text as it is (`document.title =
                    // l0_section_title`) and substitutes it only when the
                    // title is read, against the finished header; a title
                    // that an entry replaces is never read. So nothing in the
                    // title takes effect here: no `{counter:…}` advances, no
                    // footnote is defined, and no image or link is cataloged.
                    // `title` holds the attribute's value until then, as a
                    // placeholder that only says a title was seen.
                    //
                    // The title line assigns the attribute whether or not it
                    // is locked, and leaves a lock in place (see
                    // `Parser::assign_doctitle`).
                    parser.assign_doctitle(InterpretedValue::Value(doctitle_attr.clone()));

                    implicit_doctitle_str = Some(doctitle_attr.clone());
                    title = Some(doctitle_attr);
                }

                // The block metadata of the run above the title assigns the
                // *document's* `reftext` and `role` (and its ID, above),
                // mirroring Asciidoctor's `parse_document_header`, which
                // assigns them here, once the title line has assigned
                // `doctitle`. So a header attribute entry for one of them
                // (`:reftext:`, say) gives way to the block attribute line if
                // it stands in the run above the title, and replaces it if it
                // stands below. Nothing else of the run's lines is kept (a
                // block style or options), as Asciidoctor drops it
                // (`block_attrs.clear`): `[%hardbreaks]` above the title
                // assigns no `hardbreaks-option`.
                //
                // A `separator` sets the subtitle separator; it behaves exactly
                // like assigning the `title-separator` document attribute here,
                // so both mechanisms share the same partitioning logic and the
                // same modification-context lock check (an API-locked
                // `title-separator` is not overwritten by this block
                // attribute).
                if let Some(separator) = metadata.separator {
                    parser.set_attribute_by_value_from_header_checked("title-separator", separator);
                }
                if let Some(reftext) = metadata.reftext {
                    parser.assign_title_metadata("reftext", reftext);
                }
                if metadata.replaces_roles || !metadata.roles.is_empty() {
                    // Fold the role(s) into the `role` document attribute
                    // (space-joined, as Asciidoctor stores
                    // `attributes['role']`) and also retain them on the header
                    // so `Document::roles()` agrees with the document
                    // attribute (see #820).
                    parser.assign_title_metadata("role", metadata.roles.join(" "));
                    roles = metadata.roles;
                }

                source = line_mi.after;
            } else if title.is_some() && author_line.is_none() {
                // An attribute that a header entry above or the API has
                // already set is not reassigned from the author line.
                author_line = Some(AuthorLine::parse_with(line, parser, |name, value, raw| {
                    let text = AuthorAttributeText::from_author_line(value, raw);
                    author_texts.insert(name.to_owned(), text);
                }));

                implicit = ImplicitAuthorValues {
                    author: attribute_text(parser, "author"),
                    authors: attribute_text(parser, "authors"),
                    authorinitials: parser.attribute_value("authorinitials").into_owned(),
                };

                source = line_mi.after;
            } else if title.is_some()
                && author_line.is_some()
                && revision_line.is_none()
                && !line.starts_with(':')
            {
                // Asciidoctor's `RevisionInfoLineRx` rejects a line that
                // starts with a colon (a remark with neither a number nor a
                // date), so such a line is not a revision line: it ends the
                // header and begins the body.
                //
                // Like the author line, the revision line leaves alone what
                // an entry above it or the API has set.
                revision_line = Some(RevisionLine::parse(line, parser));

                source = line_mi.after;
            } else {
                if title.is_some() {
                    warnings.push(Warning::new(line, WarningKind::DocumentHeaderNotTerminated));
                }
                break;
            }
        }

        // Telling a demoted title line from a missing one takes a scan of the
        // whole leading run. Only a header in which an attribute names the
        // authors needs to know, so no other header pays for it.
        let title_line = if saw_implicit_title {
            TitleLine::Title
        } else if title.is_none()
            && ["author", "authors"]
                .iter()
                .any(|name| attribute_text(parser, name).is_some())
            && *leading_run.get_or_insert_with(|| LeadingRun::scan(source, parser))
                == LeadingRun::DemotedTitle
        {
            TitleLine::Demoted
        } else {
            TitleLine::Missing
        };

        let after = source.discard_empty_lines();
        let source = original_source.trim_remainder(source);

        if part == HeaderPart::Lines {
            return MatchAndWarnings {
                item: MatchedItem {
                    item: Self {
                        title_source,
                        title: None,
                        doctitle: None,
                        main_title: None,
                        subtitle: None,
                        resolvable_title: None,
                        id,
                        roles,
                        attributes,
                        author_line,
                        authors: vec![],
                        revision_line,
                        comments,
                        source,
                    },
                    after,
                },
                warnings,
            };
        }

        // Resolve the document's author list. The author line, when present, is
        // the source of truth; otherwise the list is derived from the `author`,
        // `authors`, and indexed `author_N` document attributes (see
        // [`resolve_authors`]).
        //
        // This comes ahead of the title's finalization below, which resolves
        // a title's attribute references against the finished header: a
        // title such as `= {firstname}'s Guide` shows the author that an
        // `:author:` entry further down names, and `= By {author}` the name
        // that an `:author:` entry is rebuilt to here.
        let author_value = author_entry.as_ref().and_then(AuthorEntry::with_email);

        let resolved_authors = resolve_authors(
            author_line.as_ref(),
            &implicit,
            author_entry,
            title_line,
            &author_texts,
            parser,
        );

        // The `authorcount` attribute is the number of authors, which nothing
        // assigns before the header does, so a reference to it above the
        // author line, or anywhere in a header without one, is unresolved.
        // An author line assigns it as it is read (see
        // [`AuthorLine::parse_with`]); otherwise it is assigned here,
        // `0` included, as Asciidoctor does at the end of the header
        // (`Parser.parse_header_metadata` and `parse_document_header`). That
        // also replaces any value an entry gave it.
        //
        // Where the author line's authors stand, the count is left as an
        // entry below the line may have changed it (`:authorcount: 5` stays
        // `5`, and `:authorcount!:` leaves it unset): Asciidoctor assigns it
        // again only when an entry below the line replaces the authors.
        if let ResolvedAuthors::Attributes(authors) = &resolved_authors {
            parser.assign_authorcount(authors.len());
        }

        let authors =
            authors_from_attributes(resolved_authors, author_value, &author_texts, parser);

        // Finalize the document (section) title, mirroring Asciidoctor's
        // `parse_document_header` doctitle handling. The `doctitle` attribute
        // retains the eager, at-title-line substitution; the section title
        // below is derived from the *final* attribute state so that:
        //
        //   - an implicit `= Title` is substituted against the finished header,
        //     as Asciidoctor substitutes it when the title is read: a reference
        //     to an attribute that the header defines or redefines further down
        //     resolves to the attribute's final value,
        //   - a `:doctitle:` attribute entry (above or below the title, or in a
        //     document with no title line at all) can supply or override it.
        //
        // A `:doctitle:` entry below the title that leaves the attribute empty
        // or unset changes neither the title nor, in the end, the attribute,
        // which gets back the value it held at the title line.
        let final_doctitle_attr = match &*parser.attribute_value("doctitle") {
            InterpretedValue::Value(v) if !v.is_empty() => Some(v.clone()),
            _ => None,
        };

        title = if saw_implicit_title {
            // A `:doctitle:` entry below the title replaces the title line's
            // title when it sets a new, non-empty value (an empty or unchanged
            // value leaves the implicit title in place).
            let replacement = final_doctitle_attr
                .as_ref()
                .filter(|dt| {
                    doctitle_entry_after_title && Some(*dt) != implicit_doctitle_str.as_ref()
                })
                .cloned();

            if replacement.is_some() {
                // The title line's title is discarded, as in Asciidoctor,
                // which converts only the title the document ends up with.
                // The title line is never built (see the title-line branch
                // above), so nothing in it takes effect: a footnote is not
                // defined, a `{counter:…}` does not advance again, an image
                // or link is not cataloged, and a reference that is still
                // missing raises no warning. So `= image:old.png[]Old` under
                // `:doctitle: image:new.png[]New` catalogs `new.png` alone.
                replacement
            } else {
                // A `:doctitle:` entry below the title that leaves the
                // attribute empty or unset does not stand. The attribute goes
                // back to the value it held at the title line, as in
                // Asciidoctor (`doc_attrs['doctitle'] = doctitle_attr_val`),
                // so `{doctitle}` in the body still names the title. The
                // entry is in force until here, so a header entry after it
                // that references `{doctitle}` sees what it left.
                if doctitle_entry_after_title
                    && final_doctitle_attr.is_none()
                    && let Some(value) = &implicit_doctitle_str
                {
                    parser.set_attribute_by_value_from_header("doctitle", value);
                }

                // The title line's title stands, and it is built here, once,
                // from the header as it ends up — after the attribute's
                // restoration just above, as Asciidoctor substitutes the
                // title only once the header has been read (see the
                // title-line branch above). When the implicit title was
                // overridden by a `doctitle` set above it, `title` already
                // holds that value, which is built as a title further down.
                //
                // The title is built from its raw source (not from the
                // attribute value) so that escaped `\{…}` and special
                // characters come out right. A `{counter:…}` in it therefore
                // advances twice in all, once for the attribute at the title
                // line and once here, as it does in Asciidoctor; a footnote is
                // defined once, by this build alone, since the header
                // substitutions do not include macros.
                //
                // Being the title line's only build, this is also the only one
                // to commit the title's deferred registrations (an image's or
                // link's catalog entry, replayed from the finished tree by
                // `apply_asset_side_effects`; see
                // `commit_title_side_effects`), so `= {project-name}
                // image:pic.png[]` enters the document catalog once (#1132).
                // No build registers an anchor the title carries, as in
                // Asciidoctor.
                if !implicit_overridden_from_above && let Some(raw) = title_source {
                    let built = build_title(CowStr::from(raw.data()), raw, parser);
                    title = Some(built.content.rendered_owned());
                    title_content = Some(commit_title_side_effects(built, parser));
                }

                title
            }
        } else {
            // No `= Title` line: a `:doctitle:` attribute entry, if any,
            // supplies the implicit document title.
            final_doctitle_attr
        };

        // A title that the `doctitle` attribute supplies — from an entry
        // above or below the title line, from an entry in a header with no
        // title line, or from the API — is converted as a title line is, as
        // in Asciidoctor, which hands the value to `Document#title=` and
        // applies the title substitutions when the title is read. So
        // `:doctitle: *Other*` gives the title `<strong>Other</strong>`,
        // while `{doctitle}` still expands to `*Other*`.
        //
        // An entry's value has already been through the header substitutions,
        // and the title substitutions run over the result: a reference left
        // unresolved there resolves here if a later entry defines the
        // attribute, and an `&lt;` written there is kept as it is.
        //
        // No title was built for this value before now, so this is the one
        // build that commits (see `commit_title_side_effects`).
        if title_content.is_none()
            && let Some(value) = title.take()
        {
            let location = doctitle_value_location(&attributes, &stored_doctitle_entries, &value)
                .unwrap_or_else(|| original_source.slice(0..0));

            let built = build_title(CowStr::from(value), location, parser);
            title = Some(built.content.rendered_owned());
            title_content = Some(commit_title_side_effects(built, parser));
        }

        // Partition the (fully substituted) document title into a main title
        // and an optional subtitle. This happens after the header has
        // been fully parsed so that a `title-separator` attribute takes
        // effect even when it is defined below the document title line.
        let separator = title_separator(parser);

        let (main_title, subtitle) = match &title {
            Some(title) => {
                let (main_title, subtitle) = partition_title(title, &separator);
                (Some(main_title), subtitle)
            }
            None => (None, None),
        };

        // A cross reference to the document as a whole shows this title (see
        // `Parser::reference_title`), which nothing below the header changes.
        parser.set_document_title(title.as_deref());

        // The value returned by `Document::doctitle()`: a `title` attribute
        // entry overrides the section title (Asciidoctor's
        // `Document#doctitle`), even when it is blank; otherwise the
        // section title is the doctitle.
        let doctitle = match &*parser.attribute_value("title") {
            InterpretedValue::Value(v) => Some(v.clone()),
            InterpretedValue::Set => Some(String::new()),
            InterpretedValue::Unset => title.clone(),
        };

        // A document title carrying an explicit ID (`[#id]` above `= Title`)
        // registers that ID in the catalog, mirroring Asciidoctor, which
        // registers the document itself under its ID. Without this, a
        // cross-reference to the document (`<<id>>`) finds no catalog entry and
        // falls back to the bracketed `[id]` form instead of the title's
        // reference text. The reference text follows the same precedence as a
        // whole-document self-reference (see
        // [`this_document_reference`](crate::content::this_document_reference)):
        // an explicit `reftext` attribute, otherwise the document title. That
        // is the title itself, not the `title` attribute that overrides it in
        // `Document::doctitle()`: Asciidoctor has removed that attribute by
        // the time it converts the body. A reference where the attribute is set
        // carries the text itself (see `Parser::document_reftext_has_changed`).
        // The header is parsed before the
        // body, so this ID registers ahead of any body anchor; a later
        // duplicate is ignored here and reported by the body parse.
        //
        // The two are not alike. The title is already rendered. An explicit
        // reftext is source text however it was written — a `reftext`
        // attribute or a `[[id,reftext]]` anchor above the title, or a
        // `:reftext:` entry below it — so it takes the reftext substitutions
        // here, as a block's or a section's does when it is registered (see
        // `apply_reftext_subs`), and the catalog holds rendered text either
        // way. A warning those substitutions raise is reported at the header,
        // which holds every place the reftext can be written in the document.
        if let Some(doc_id) = id.as_deref() {
            let reftext = match &*parser.attribute_value("reftext") {
                InterpretedValue::Value(reftext) if !reftext.is_empty() => Some(
                    apply_reftext_subs(reftext, source.trim_trailing_whitespace(), parser),
                ),
                _ => title.clone(),
            };

            let _ = parser.register_ref(doc_id, reftext.as_deref(), RefType::Section);
            parser.set_document_id(doc_id);
        }

        // A title that holds a cross-reference is rendered with the reference
        // unresolved until the whole document has been parsed; resolution
        // installs the resolved one (see `install_resolved_title`). What a
        // reference to the document is recognized by is recorded here, so
        // resolution can give one that shows the title the resolved one.
        //
        // The title of an AsciiDoc table cell's nested document is not the
        // document's: a reference to the document as a whole names the
        // outermost one, and a cell title is resolved on its own, like any
        // other content of the cell (see `AsciiDocCell`).
        let resolvable_title = title_content
            .as_ref()
            .filter(|content| content.deferred_parts().is_some())
            .map(|content| {
                let reftext = parser
                    .attribute_value("reftext")
                    .as_str()
                    .is_some_and(|reftext| !reftext.is_empty());

                let outermost = parser.nested_document_depth == 0;

                // `doctitle` is the title unless a `title` entry overrides it.
                let doctitle_follows_title =
                    matches!(&*parser.attribute_value("title"), InterpretedValue::Unset);

                // A reference to the ID registered above shows the title
                // unless a `reftext` takes its place; a `title` entry does not
                // (see the registration). One to the document as a whole
                // is marked when it does (see `this_document_reference`).
                let reference = DocumentReference {
                    id: id.clone().filter(|_| outermost),
                    outermost,
                    header_sets_reftext: reftext,
                    header_sets_title_attribute: !doctitle_follows_title,
                };

                // Only the outermost document's title is the one a reference
                // to the document demands while the document is parsed. While
                // the `title` attribute is set, a reference carries that for
                // its text and does not demand the title, but an entry in the
                // body can unset the attribute.
                if outermost && let Some(title) = RecomputableTitle::new(content, parser) {
                    title_freeze::register_document_title(
                        parser,
                        RecomputableDocumentTitle {
                            title,
                            reference: reference.clone(),
                        },
                    );
                }

                ResolvableTitle {
                    separator,
                    doctitle_follows_title,
                    reference,
                }
            });

        // A header that leaves the `doctitle` attribute unset takes it from
        // the `title` attribute, when that is set: Asciidoctor's
        // `Document#save_attributes` fills in a missing `doctitle` from
        // `Document#doctitle` once the header is read, and that reads the
        // `title` attribute. So `{doctitle}` is `Ti` in the body below a lone
        // `:title: Ti` entry, although the document has no title. The
        // attribute is assigned as a title line assigns it, lock or no lock.
        //
        // A title line always leaves `doctitle` set, so this is only for a
        // header without one.
        if !saw_implicit_title && *parser.attribute_value("doctitle") == InterpretedValue::Unset {
            let title_attribute = parser.attribute_value("title").into_owned();

            if title_attribute != InterpretedValue::Unset {
                parser.assign_doctitle(title_attribute);
            }
        }

        MatchAndWarnings {
            item: MatchedItem {
                item: Self {
                    title_source,
                    title: title_content,
                    doctitle,
                    main_title,
                    subtitle,
                    resolvable_title,
                    id,
                    roles,
                    attributes,
                    author_line,
                    authors,
                    revision_line,
                    comments,
                    source: source.trim_trailing_whitespace(),
                },
                after,
            },
            warnings,
        }
    }

    /// Return a [`Span`] describing the raw document title, if there was one.
    pub fn title_source(&self) -> Option<Span<'src>> {
        self.title_source
    }

    /// Returns the inline tree of the document title, of which
    /// [`title`](Self::title) is the rendered form.
    ///
    /// The title is parsed from the `= Title` line or, when the `doctitle`
    /// attribute supplies the title instead, from that attribute's value. In
    /// the second case the nodes are located in the value of the attribute
    /// entry that set it, and when the title's text is not exactly what is
    /// written there (the entry's value holds an attribute reference, say)
    /// each node spans that whole value. A title that comes from the API is
    /// written nowhere in the document, so its nodes sit on an empty span at
    /// the start of the header.
    ///
    /// `None` when the document has no title.
    pub fn title_inlines(&self) -> Option<&[InlineNode<'src>]> {
        self.title.as_ref().map(Content::inlines)
    }

    /// Return the document's title, if there was one, having applied the
    /// title substitutions: to the `= Title` line or, when the `doctitle`
    /// attribute supplies the title instead, to that attribute's value.
    ///
    /// If the title contains a subtitle (see [`subtitle`]), this returns the
    /// full, combined title. Use [`main_title`] to obtain only the portion
    /// preceding the subtitle.
    ///
    /// [`subtitle`]: Self::subtitle
    /// [`main_title`]: Self::main_title
    pub fn title(&self) -> Option<&str> {
        self.title.as_ref().map(Content::rendered_str)
    }

    /// The content of the document title, which holds its unresolved
    /// cross-references (if any) until resolution runs.
    pub(crate) fn title_content(&self) -> Option<&Content<'src>> {
        self.title.as_ref()
    }

    /// What a reference to the document that shows the title is recognized
    /// by, when the title holds a cross-reference. `None` for any other
    /// title, which resolution cannot change.
    pub(crate) fn document_reference(&self) -> Option<&DocumentReference> {
        self.resolvable_title
            .as_ref()
            .map(|resolvable| &resolvable.reference)
    }

    /// Installs `resolution`, the resolution of a title that holds a
    /// cross-reference, when there is one: the title's rendering, and the
    /// destinations of its cross-references in its inline tree. The values
    /// derived from the title follow it: the main title and subtitle are
    /// partitioned again, at the separator they were partitioned at, and the
    /// effective title is the resolved one unless a `title` entry overrides it.
    ///
    /// The footnotes the title defines are folded from its tree once the
    /// destinations are in it, for the footnote pass to install (see
    /// [`Content::collect_own_folded_footnotes`]).
    pub(crate) fn install_resolved_title(
        &mut self,
        resolution: &Resolution,
        renderer: &dyn InlineRenderer,
        warnings: &mut ReferenceWarnings<'src>,
    ) {
        // A title that holds a cross-reference always has a
        // `ResolvableTitle`.
        if let Some(content) = self.title.as_mut()
            && let Some(resolvable) = &self.resolvable_title
        {
            content.set_rendered(resolution.rendered.clone());
            content.mirror_tree_xref_resolution(
                &resolution.block_ordered,
                &resolution.footnote_ordered,
            );
            content.collect_own_folded_footnotes(renderer, warnings);

            let (main_title, subtitle) =
                partition_title(&resolution.rendered, &resolvable.separator);
            self.main_title = Some(main_title);
            self.subtitle = subtitle;

            if resolvable.doctitle_follows_title {
                self.doctitle = Some(resolution.rendered.clone());
            }
        }
    }

    /// Takes the title out of the header, as an AsciiDoc table cell keeps it
    /// for its nested document.
    pub(crate) fn take_title(&mut self) -> Option<Content<'src>> {
        self.title.take()
    }

    /// Return the effective document title, applying the override precedence of
    /// Asciidoctor's `Document#doctitle`: a `title` attribute entry (even a
    /// blank one) takes priority over the section [`title`], which in turn may
    /// have been supplied or overridden by a `:doctitle:` attribute entry.
    ///
    /// This backs [`Document::doctitle`] and can differ from [`title`]: for
    /// `= Document Title` followed by `:title: Override`, [`title`] is
    /// `Document Title` while this is `Override`.
    ///
    /// [`title`]: Self::title
    /// [`Document::doctitle`]: crate::Document::doctitle
    pub(crate) fn doctitle(&self) -> Option<&str> {
        self.doctitle.as_deref()
    }

    /// Return the effective document title (see [`doctitle`]) with any
    /// rendered markup stripped down to plain text, mirroring Ruby
    /// Asciidoctor's `Document#doctitle(sanitize: true)`.
    ///
    /// This is intended for contexts where markup is not allowed, such as
    /// the text of the standalone HTML `<title>` element: a title rendered
    /// with formatting (`*bold*`) or an inline macro (`image:...[]`) has that
    /// markup removed rather than passed through verbatim.
    ///
    /// [`doctitle`]: Self::doctitle
    pub(crate) fn doctitle_sanitized(&self) -> Option<String> {
        self.doctitle.as_deref().map(sanitize_title)
    }

    /// Return the main portion of the document title, if there was a title.
    ///
    /// When the document title contains a subtitle separator (a colon followed
    /// by a space, by default), the title is partitioned into a main title and
    /// a [`subtitle`]. This returns the portion preceding the final separator.
    /// When there is no subtitle, this is identical to [`title`].
    ///
    /// [`subtitle`]: Self::subtitle
    /// [`title`]: Self::title
    pub fn main_title(&self) -> Option<&str> {
        self.main_title.as_deref()
    }

    /// Return the document's subtitle, if the title contained one.
    ///
    /// A subtitle is the text following the final subtitle separator in the
    /// document title. The separator defaults to a colon followed by a space
    /// (`:{sp}`) and can be overridden with the `title-separator` document
    /// attribute. Returns `None` when the title has no subtitle.
    pub fn subtitle(&self) -> Option<&str> {
        self.subtitle.as_deref()
    }

    /// Return the document's ID, if one was assigned.
    ///
    /// A document ID is set with a block attribute line directly above the
    /// document title, using either the shorthand (`[#id]`) or longhand
    /// (`[id=id]`) syntax. Returns `None` when no such ID was given.
    pub fn id(&self) -> Option<&str> {
        self.id.as_deref()
    }

    /// Return the document's role(s), if any were assigned.
    ///
    /// Roles are set with a block attribute line directly above the document
    /// title, using either the shorthand (`[.role]`) or longhand (`[role=…]`)
    /// syntax. Shorthand roles combine, on one line or over several, and a
    /// longhand `role=` replaces the roles from the lines above it, as they do
    /// for a block. The same role(s) are also folded into
    /// the `role` document attribute (space-joined), so the block accessor and
    /// the document attribute agree. Returns an empty vector when no role was
    /// given.
    pub fn roles(&self) -> Vec<&str> {
        self.roles.iter().map(String::as_str).collect()
    }

    /// Return an iterator over the attributes in this header.
    pub fn attributes(&self) -> HeaderAttributes<'_> {
        HeaderAttributes::new(&self.attributes)
    }

    /// Returns the attribute entries of this header, which, unlike those that
    /// [`attributes`](Self::attributes) yields, outlive it.
    pub(crate) fn into_attributes(self) -> Vec<Attribute<'src>> {
        self.attributes
    }

    /// Returns the author line, if found.
    pub fn author_line(&self) -> Option<&AuthorLine<'src>> {
        self.author_line.as_ref()
    }

    /// Returns the document's authors.
    ///
    /// Authors may be declared on the [author line] or via the `author` /
    /// `author_N` (and companion `email_N`, …) document attributes; this
    /// returns the resolved list regardless of which mechanism was used. When
    /// the document has no author information, the slice is empty.
    ///
    /// The list agrees with the document attributes as they stand at the end of
    /// the header, as it does in Asciidoctor: the first author's
    /// [`name`](Author::name) is the value of the `author` attribute, its
    /// [`firstname`](Author::firstname) that of `firstname`, and so on, and any
    /// other author has the values of `author_N`, `firstname_N`, …. So an
    /// attribute entry that changes one of these attributes shows here too,
    /// even where it leaves the parts of a name out of step with the name. In
    ///
    /// ```asciidoc
    /// = Title
    /// :author: Entry Author
    /// Line Q Author
    /// ```
    ///
    /// the entry above the author line decides `author`, but the line decides
    /// the name parts, and the author returned has the name `Entry Author` and
    /// the first name `Line`. For the authors as the author line itself gives
    /// them, use [`AuthorLine::authors`].
    ///
    /// There is one exception: the email in an entry such as `:author: Jane Doe
    /// <jane@example.com>` is part of the `author` attribute, but not of the
    /// author's name.
    ///
    /// Changes that the document body makes to these attributes are not
    /// reflected.
    ///
    /// [author line]: https://docs.asciidoctor.org/asciidoc/latest/document/author-line/
    pub fn authors(&self) -> &[Author] {
        &self.authors
    }

    /// Returns the revision line, if found.
    pub fn revision_line(&self) -> Option<&RevisionLine<'src>> {
        self.revision_line.as_ref()
    }

    /// Return an iterator over the comments in this header.
    pub fn comments(&self) -> Comments<'_> {
        Comments::new(&self.comments)
    }
}

impl<'src> HasSpan<'src> for Header<'src> {
    fn span(&self) -> Span<'src> {
        self.source
    }
}

/// If `line` opens a `////` block comment, consume the comment block and
/// return the source position immediately after its closing delimiter together
/// with a flag reporting whether a closing delimiter was found; otherwise
/// return `None`.
///
/// A block comment delimiter is a line of four or more forward slashes and
/// nothing else, matching Asciidoctor's comment-block delimiter (a line of
/// exactly three slashes instead terminates the header and is handled by the
/// caller). The closing delimiter must repeat the opening line exactly; when
/// it is absent the block runs to the end of the input, mirroring
/// Asciidoctor's `read_lines_until`, and the returned flag is `false` so the
/// caller can warn that the comment block was never terminated.
///
/// `after` is the source immediately following `line` (the opening delimiter).
fn skip_block_comment<'src>(line: Span<'src>, after: Span<'src>) -> Option<(Span<'src>, bool)> {
    let delimiter = line.data();
    if delimiter.len() < 4 || !delimiter.bytes().all(|b| b == b'/') {
        return None;
    }

    let mut next = after;
    let mut terminated = false;
    while !next.is_empty() {
        let line_mi = next.take_normalized_line();
        next = line_mi.after;
        if line_mi.item.data() == delimiter {
            terminated = true;
            break;
        }
    }

    Some((next, terminated))
}

/// What the run of lines at the top of a document leads to: the lines that
/// Asciidoctor's `parse_block_metadata_lines` reads before
/// `is_next_line_doctitle?` looks for the document title.
///
/// Those are block attribute lines and `[[id]]` block anchors (see
/// [`is_document_metadata_line`]), block titles (`.Title`, see
/// [`block_title_text`]), attribute entries, line comments and `////` comment
/// blocks, with any number of blank lines between them. Whatever their order,
/// the line after them is the one that may be the document title.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum LeadingRun {
    /// The document title follows the run, and the run's block metadata is
    /// the document's (see the header loop in [`Header::parse_part`]).
    Title,

    /// A title line follows the run, but a block title in the run keeps it
    /// from being the document title: a document has no block title. The
    /// document has no title then, and the `= …` line is a level-0 section
    /// heading in the body (matching Asciidoctor, which logs "level 0
    /// sections can only be used when doctype is book").
    ///
    /// Nothing of the run's block metadata is folded into the document. The
    /// header ends at the run's first block attribute line or block title, so
    /// the block parser sees them, the demoted `= …` line and the content
    /// below. It carries the block metadata over to the level-0 section and
    /// the block title to the first block in it, as Asciidoctor does
    /// (`finalize_header block_attrs`). Under any doctype other than `book`,
    /// `SectionBlock::parse` also raises
    /// `WarningKind::Level0SectionHeadingNotSupported` for the section.
    DemotedTitle,

    /// No title line follows the run.
    NoTitle,
}

impl LeadingRun {
    /// Scans the run that `source` begins, or stands in, and reports what it
    /// leads to.
    ///
    /// The run's *effective* block style gates the title: if it resolves to
    /// `discrete`/`float`, the following level-0 (`=`) heading is a discrete
    /// floating title rather than the document title (Asciidoctor's
    /// `is_next_line_section?`), so this reports [`NoTitle`](Self::NoTitle).
    /// Neither the metadata nor the heading is then folded into the header;
    /// both are left for the block parser, which produces a
    /// `SectionType::Discrete` heading (see #1014). The effective style is
    /// tracked with last-wins semantics that mirror `BlockAttributeLines` (in
    /// `attributes::attrlist`) — a line that specifies a block style overrides
    /// the running one, and a line with none leaves it unchanged — so the
    /// header's decision always agrees with the `BlockMetadata::is_discrete`
    /// decision the block parser would make on the same run.
    ///
    /// The attribute entries are applied, as the header will apply them, and
    /// the attribute references in the block metadata lines resolved, as the
    /// header will resolve them, but against a scratch copy of `parser` (made
    /// at the first line that needs it), so the look-ahead has no side effects:
    /// no `{counter:…}` in the run advances. The block style of a block
    /// attribute line is read from the line as resolved (see
    /// [`resolved_metadata_line_block_style_is_discrete`]), so `[{s}]` under
    /// `:s: discrete` is a `discrete` style, as in Asciidoctor. That is what
    /// lets a `:leveloffset:` entry decide, as it does in Asciidoctor, whether
    /// the heading below it is the document title (under `-1`, a `==` heading
    /// is), with the value that the header will give it.
    fn scan(source: Span<'_>, parser: &Parser) -> Self {
        let run = RunScan::of(source, parser);

        match run.end {
            Some((line, level_offset))
                if !run.style_is_discrete
                    && document_title_marker(line, level_offset).is_some() =>
            {
                if run.has_block_title {
                    Self::DemotedTitle
                } else {
                    Self::Title
                }
            }
            _ => Self::NoTitle,
        }
    }

    /// Whether a title line follows the run, whether or not it is the
    /// document title.
    fn ends_in_title_line(self) -> bool {
        self != Self::NoTitle
    }
}

/// What [`LeadingRun::scan`] reads of a run: the run's effective block style,
/// whether it holds a block title, and the line that ends it.
struct RunScan<'src> {
    /// Whether the run's effective block style is `discrete` or `float`.
    style_is_discrete: bool,

    /// Whether the run holds a block title.
    has_block_title: bool,

    /// The line after the run, with the `leveloffset` in effect at it; `None`
    /// if the source ends with the run.
    end: Option<(Span<'src>, i32)>,
}

impl<'src> RunScan<'src> {
    /// Scans the run that `source` begins, or stands in (see
    /// [`LeadingRun::scan`]).
    fn of(mut source: Span<'src>, parser: &Parser) -> Self {
        /// Applies the attribute entry that `source` begins with, if it does,
        /// to `scratch`, and returns the source that follows the entry.
        fn apply_entry<'src>(source: Span<'src>, scratch: &mut Parser) -> Option<Span<'src>> {
            let attr = Attribute::parse(source, scratch)?;
            scratch.set_attribute_from_header(&attr.item, &mut vec![]);
            Some(attr.after)
        }

        let mut scratch: Option<Parser> = None;
        let mut style_is_discrete = false;
        let mut has_block_title = false;

        while !source.is_empty() {
            let line_mi = source.take_normalized_line();
            let line = line_mi.item;

            if line.is_empty() || (line.starts_with("//") && !line.starts_with("///")) {
                source = line_mi.after;
            } else if let Some((after, _)) = skip_block_comment(line, line_mi.after) {
                source = after;
            } else if line.starts_with(':')
                && let Some(after) =
                    apply_entry(source, scratch.get_or_insert_with(|| parser.clone()))
            {
                source = after;
            } else if block_title_text(line).is_some() {
                // A block title carries no block style, so it leaves the
                // running effective style unchanged.
                has_block_title = true;
                source = line_mi.after;
            } else if is_document_metadata_line(line) {
                // Fold this line's block style into the running effective
                // style (last-wins), leaving it unchanged when the line
                // specifies none.
                //
                // The header parses the line where it stands (see
                // `Header::parse_part`), so an attribute reference in it, the
                // only thing in it that can change the parser, is resolved
                // here too: a `{counter:…}` in it advances before one in an
                // entry below, as it does there. The style is read from the
                // line as resolved, as Asciidoctor substitutes attributes
                // into the whole attribute list before it reads the style
                // (`parse_block_metadata_line`).
                if let Some(is_discrete) =
                    resolved_metadata_line_block_style_is_discrete(line, &mut scratch, parser)
                {
                    style_is_discrete = is_discrete;
                }

                source = line_mi.after;
            } else {
                let level_offset = scratch.as_ref().unwrap_or(parser).level_offset();

                return Self {
                    style_is_discrete,
                    has_block_title,
                    end: Some((line, level_offset)),
                };
            }
        }

        Self {
            style_is_discrete,
            has_block_title,
            end: None,
        }
    }
}

/// Whether the effective block style of the run of block metadata that
/// `source` holds, the lines above the document title read so far, is
/// `discrete` or `float`, as the header will find it (see
/// [`LeadingRun::scan`]): with the attribute entries of the run applied, as
/// the header applies them, and the attribute references in its block
/// attribute lines resolved, on a scratch copy of `parser`.
///
/// This is how the preprocessor's header tracker reads a style that an
/// attribute reference gives, since the preprocessor may not have applied an
/// entry that the header applies (see `HeaderPhase::after_line`).
pub(crate) fn leading_run_style_is_discrete(source: &str, parser: &Parser) -> bool {
    RunScan::of(Span::new(source), parser).style_is_discrete
}

/// Returns the ATX marker character and its run length for a `line` that is a
/// document title under the running `level_offset`, or `None` if the line is
/// not a document title.
///
/// Both the AsciiDoc marker (`=`) and the Markdown-style marker (`#`) are
/// accepted, mirroring the alternation at the head of Asciidoctor's
/// section-title regex. A line is the document title when its *effective* level
/// — the syntactic level (marker run length minus one) shifted by
/// `level_offset` — is 0, mirroring Asciidoctor's `is_next_line_doctitle?`.
/// With no offset in effect this is exactly a single `=`/`#` marker; a negative
/// `:leveloffset:` lets a deeper heading (`==` under `-1`) coerce to the
/// document title, and a positive offset stops a bare `=` from being one.
///
/// The marker character and run length are returned so the caller can strip the
/// markers and require a symmetric close of the same character and width.
fn document_title_marker(line: Span<'_>, level_offset: i32) -> Option<(char, usize)> {
    let (marker, count) = title_marker(line)?;

    // The effective level — the syntactic level (run length minus one) shifted
    // by the running `leveloffset` — must be 0 for the line to be the document
    // title.
    let syntactic_level = (count as i32) - 1;
    if syntactic_level.saturating_add(level_offset) != 0 {
        return None;
    }

    Some((marker, count))
}

/// Returns the ATX marker character and its run length for a `line` that is a
/// section title at some level (`= …` through `====== …`, or their `#` forms),
/// so that it is the document title under some `leveloffset` (see
/// [`document_title_marker`]); `None` if it is no section title at all.
pub(crate) fn title_marker(line: Span<'_>) -> Option<(char, usize)> {
    let data = line.data();

    let marker = if data.starts_with('=') {
        '='
    } else if data.starts_with('#') {
        '#'
    } else {
        return None;
    };

    // Count the leading marker run; a run longer than six is not a heading at
    // all (`======` is the deepest section title).
    let count = data.chars().take_while(|&c| c == marker).count();
    if count > 6 {
        return None;
    }

    // The marker run must be followed by a blank — a space or a tab — matching
    // the section parser's `take_required_whitespace` and Asciidoctor's
    // `[ \t]+` in the section-title regex. Accepting a tab (not just a space)
    // keeps a tab-delimited heading shifted to effective level 0 on the same
    // doctitle path as its space-delimited form.
    if !data[count..].starts_with([' ', '\t']) {
        return None;
    }

    Some((marker, count))
}

/// Classifies the block style of a single bracket-delimited document-metadata
/// `line`, read structurally (the attribute list is *not* parsed):
///
/// * `None` — the line specifies no block style (a `[[id]]` anchor, a shorthand
///   line whose first positional leads with `.`/`#`/`%`, or a named-first
///   attribute list such as `[reftext=…]`), so it leaves a running style
///   unchanged.
/// * `Some(true)` — the block style is `discrete` or `float`.
/// * `Some(false)` — the block style is some other value (e.g. `[appendix]`).
///
/// This reads a line with no attribute reference in it, where the raw text is
/// the resolved text: a line with one is read by
/// [`resolved_metadata_line_block_style_is_discrete`], once the references
/// are resolved (on a scratch parser, so that no `{counter:…}` advances). A
/// block style is the first positional attribute's leading shorthand token.
pub(crate) fn metadata_line_block_style_is_discrete(line: Span<'_>) -> Option<bool> {
    metadata_line_block_style(line).map(|style| style == "discrete" || style == "float")
}

/// Returns the block style that a bracket-delimited document-metadata `line`
/// specifies, read structurally as
/// [`metadata_line_block_style_is_discrete`] describes, or `None` if it
/// specifies none.
pub(crate) fn metadata_line_block_style(line: Span<'_>) -> Option<&str> {
    // Drop the enclosing square brackets (the caller has confirmed they are
    // present via [`is_document_metadata_line`]).
    let inner = line.slice(1..line.len() - 1).data();

    // A `[[id]]` / `[[id,reftext]]` block anchor still has its inner brackets
    // and carries no block style.
    if inner.starts_with('[') {
        return None;
    }

    // The block style is the leading shorthand token of the first positional
    // attribute: a run of name characters terminated by a shorthand delimiter
    // (`.`, `#`, `%`), a comma, whitespace, or the end of the attribute.
    let token_len = inner
        .find(|c: char| !(c.is_ascii_alphanumeric() || c == '-' || c == '_'))
        .unwrap_or(inner.len());

    // A first positional that leads with a shorthand delimiter (`[#id]`,
    // `[.role]`, `[%option]`), or a `=` that makes the token a named attribute
    // name (`[reftext=…]`), carries no block style.
    if token_len == 0 || inner[token_len..].starts_with('=') {
        return None;
    }

    inner.get(..token_len)
}

/// Classifies the block style of a document-metadata `line` as
/// [`metadata_line_block_style_is_discrete`] does, but after resolving the
/// attribute references in it, as Asciidoctor's `parse_block_metadata_line`
/// does (`parse_attributes … sub_input: true`) before it reads the style.
///
/// A line with no `{` has nothing to resolve, and is read structurally. A line
/// with one is parsed (see [`parse_document_metadata`]) against `scratch`,
/// which is made from `parser` if it is not there yet. The caller owns
/// `scratch` and drops it, so whatever the references change in the parser (a
/// `{counter:…}` advancing) stays out of `parser`; a caller that reads several
/// lines in order keeps the same `scratch` across them, so a counter advances
/// from one to the next as in the real parse.
fn resolved_metadata_line_block_style_is_discrete(
    line: Span<'_>,
    scratch: &mut Option<Parser>,
    parser: &Parser,
) -> Option<bool> {
    if !line.contains('{') {
        return metadata_line_block_style_is_discrete(line);
    }

    let (metadata, _) =
        parse_document_metadata(line, scratch.get_or_insert_with(|| parser.clone()));
    metadata.block_style_is_discrete
}

/// Reports whether `line` is a block attribute line that this crate folds into
/// document metadata when it appears above the document title.
///
/// This captures the purely syntactic acceptance rules shared by the lookahead
/// ([`LeadingRun::scan`]) and the folding step ([`parse_document_metadata`]):
/// the line must be bracket-delimited. Both a block attribute list (`[#id]`,
/// `[reftext=…]`, …) and a `[[id]]` / `[[id,reftext]]` block anchor are
/// accepted, the anchor only when its ID is a valid XML name (as the block
/// parser requires of any block anchor, and Asciidoctor's `BlockAnchorRx` of a
/// block anchor above the document title). The empty forms, `[]` and `[[]]`,
/// are accepted too, as they are by Asciidoctor's `BlockAttributeListRx` and
/// `BlockAnchorRx`. Neither `[[1a]]` is, nor a line whose contents cannot start
/// an attribute list, such as `[ x]` or `[-x]`.
pub(crate) fn is_document_metadata_line(line: Span<'_>) -> bool {
    if !(line.starts_with('[') && line.ends_with(']')) {
        return false;
    }

    let inner = line.slice(1..line.len() - 1);

    // A `[[anchor]]` block anchor is document metadata when it names a valid
    // anchor or nothing at all (`[[]]`). Any other line that starts with `[[`,
    // such as an inline anchor at the start of paragraph text
    // (`[[id]]text[x]`), is not metadata at all: `[` cannot start an attribute
    // list.
    if inner.starts_with('[') {
        if !inner.ends_with(']') {
            return false;
        }

        let anchor = inner.slice(1..inner.len() - 1);
        return anchor.is_empty() || split_block_anchor(anchor).0.is_xml_name();
    }

    is_block_attrlist_body(inner.data())
}

/// Splits the text of a `[[id]]` / `[[id,reftext]]` block anchor, the text
/// *between* its inner brackets, into the ID and the reftext, at the first
/// comma. Whitespace around the reftext is not part of it, as in the block
/// parser.
///
/// A comma in the final position leaves the whole span — trailing comma
/// included — as the ID, which then fails XML-name validation, matching the
/// block parser.
fn split_block_anchor(anchor: Span<'_>) -> (Span<'_>, Option<Span<'_>>) {
    match anchor.position(|c| c == ',') {
        Some(comma) if comma < anchor.len() - 1 => (
            anchor.slice(0..comma),
            Some(
                anchor
                    .slice(comma + 1..anchor.len())
                    .discard_whitespace()
                    .trim_trailing_whitespace(),
            ),
        ),
        _ => (anchor, None),
    }
}

/// Document metadata from the block attribute lines and block anchors of the
/// run above the document title (see [`LeadingRun`]): of one line, or of every
/// line of the run read so far (see [`absorb`](Self::absorb)).
///
/// Each field holds an already-owned copy of a recognized value, so the caller
/// can apply them without borrowing the (dropped) attribute list.
#[derive(Default)]
struct DocumentMetadata {
    id: Option<String>,

    /// Whether the line is an empty block anchor (`[[]]`), which takes away
    /// the ID that a line above it gave.
    clears_id: bool,

    separator: Option<String>,
    reftext: Option<String>,

    /// The roles, in the order Asciidoctor gives them (see
    /// [`Attrlist::block_roles`]).
    roles: Vec<String>,

    /// Whether a formal `role=` attribute is among the sources of
    /// [`roles`](Self::roles): one replaces the roles from the lines above it,
    /// with none at all if it is empty.
    replaces_roles: bool,

    /// Whether the line's block style is `discrete` or `float`, `None` when it
    /// has none (as [`metadata_line_block_style_is_discrete`] reports it, but
    /// of the line with its attribute references resolved). Only the
    /// look-ahead reads it (see
    /// [`resolved_metadata_line_block_style_is_discrete`]); the header takes a
    /// run with such a style as no document metadata at all, so
    /// [`absorb`](Self::absorb) leaves it out.
    block_style_is_discrete: Option<bool>,
}

impl DocumentMetadata {
    /// Adds the metadata of a later line of the run to this. As in the
    /// attributes that Asciidoctor's `parse_block_metadata_lines` collects, the
    /// later line's `id`, `separator` and `reftext` replace those above it.
    /// So does its formal `role=` attribute, while its shorthand roles
    /// (`[.role]`) add to those above it (see #821), as they do for a block.
    fn absorb(&mut self, later: Self) {
        if later.id.is_some() || later.clears_id {
            self.id = later.id;
        }
        if later.separator.is_some() {
            self.separator = later.separator;
        }
        if later.reftext.is_some() {
            self.reftext = later.reftext;
        }
        if later.replaces_roles {
            self.roles.clear();
            self.replaces_roles = true;
        }
        self.roles.extend(later.roles);
    }
}

/// Parse a metadata line appearing above the document title into
/// [`DocumentMetadata`], dispatching on its form: a `[[id]]` / `[[id,reftext]]`
/// block anchor, or a block attribute list (e.g. `[reftext="…"]`, `[#id]`,
/// `[role=…]`, `[separator=::]`).
///
/// `line` is a document metadata line (see [`is_document_metadata_line`]).
/// Returns the metadata together with any warnings raised while parsing. The
/// header parses the line only once it is known to consume it as document
/// metadata, so the warnings are surfaced only then; otherwise the line is left
/// for the block parser, which reports them on its own path. (The look-ahead
/// that finds out, [`LeadingRun::scan`], parses it too, to resolve its
/// attribute references against a scratch parser, and drops the result.)
fn parse_document_metadata<'src>(
    line: Span<'src>,
    parser: &Parser,
) -> (DocumentMetadata, Vec<Warning<'src>>) {
    // Drop the enclosing square brackets.
    let inner = line.slice(1..line.len() - 1);

    // A `[[id]]` / `[[id,reftext]]` block anchor still has its inner brackets
    // (`is_document_metadata_line` has checked the closing one, and the ID).
    if inner.starts_with('[') {
        let anchor = inner.slice(1..inner.len() - 1);

        // An empty one names nothing, which the block parser warns about too.
        // In Asciidoctor it sets the `id` to nil.
        if anchor.is_empty() {
            let metadata = DocumentMetadata {
                clears_id: true,
                ..DocumentMetadata::default()
            };
            let warning = Warning::new(anchor, WarningKind::EmptyBlockAnchorName);
            return (metadata, vec![warning]);
        }

        return (parse_document_metadata_anchor(anchor, parser), vec![]);
    }

    let MatchAndWarnings {
        item: MatchedItem {
            item: attrlist,
            after: _,
        },
        warnings,
    } = Attrlist::parse(inner, parser, AttrlistContext::Block);

    let metadata = DocumentMetadata {
        id: attrlist.id().map(str::to_string),
        clears_id: false,
        separator: attrlist
            .named_attribute("separator")
            .map(|attr| attr.value().to_string()),
        reftext: attrlist
            .named_attribute("reftext")
            .map(|attr| attr.value().to_string()),
        roles: attrlist
            .block_roles()
            .iter()
            .map(|r| r.to_string())
            .collect(),
        replaces_roles: attrlist.named_attribute("role").is_some(),
        block_style_is_discrete: attrlist
            .block_style()
            .map(|style| style == "discrete" || style == "float"),
    };

    (metadata, warnings)
}

/// Fold a `[[id]]` / `[[id,reftext]]` block anchor above the document title
/// into [`DocumentMetadata`]. `anchor` is the text *between* the inner brackets
/// (`id` or `id,reftext`), whose ID [`is_document_metadata_line`] has found to
/// be a valid XML name.
///
/// Attribute references in the reftext are resolved against the attributes in
/// effect at the anchor, mirroring the section/block anchor path (see
/// [`substitute_attributes_in_reftext`]) rather than the doctitle's
/// `SpecialCharacters`-plus-references header substitution.
fn parse_document_metadata_anchor(anchor: Span<'_>, parser: &Parser) -> DocumentMetadata {
    let (id, reftext) = split_block_anchor(anchor);

    DocumentMetadata {
        id: Some(id.data().to_string()),
        clears_id: false,
        separator: None,
        reftext: reftext
            .map(|reftext| substitute_attributes_in_reftext(reftext, parser).to_string()),
        roles: vec![],
        replaces_roles: false,
        block_style_is_discrete: None,
    }
}

/// Partition a document title into its main title and optional subtitle.
///
/// The separator is the value of the `title-separator` document attribute
/// (defaulting to `:`) with a single space appended. The separator is searched
/// for from the end of the title, so only the last occurrence partitions the
/// title. When the separator is not present, the entire title is the main
/// title and there is no subtitle.
///
/// `separator` is the one [`title_separator`] reads, with its space.
fn partition_title(title: &str, separator: &str) -> (String, Option<String>) {
    match title.rfind(separator) {
        Some(index) => {
            let main_title = title[..index].to_string();
            let subtitle = title[index + separator.len()..].to_string();
            (main_title, Some(subtitle))
        }
        None => (title.to_string(), None),
    }
}

/// The separator [`partition_title`] partitions a title at: the
/// `title-separator` document attribute (defaulting to `:`) with a single
/// space appended.
fn title_separator(parser: &Parser) -> String {
    // Read the configured `title-separator` document attribute directly. Unlike
    // `Parser::attribute_value`, this bypasses the counter overlay: the title
    // separator is a configuration attribute, never a counter, and Asciidoctor
    // likewise resolves it with a plain attribute lookup.
    let separator = match parser.effective_attribute("title-separator") {
        Some(av) => match &av.value {
            InterpretedValue::Value(value) if !value.is_empty() => value.as_str(),
            _ => ":",
        },
        None => ":",
    };

    format!("{separator} ")
}

/// How much of a header [`Header::parse_part`] reads.
#[derive(Clone, Copy, Eq, PartialEq)]
enum HeaderPart {
    /// The whole header, with what its end derives (see [`Header::parse`]).
    Whole,

    /// Only its lines (see [`Header::read_lines`]).
    Lines,
}

/// What some of the author attributes held just after the author line, which
/// tells whether an entry below the line changed one. All are unset when there
/// is no such line.
struct ImplicitAuthorValues {
    author: Option<String>,
    authors: Option<String>,
    authorinitials: InterpretedValue,
}

/// The author named by the latest `:author:` entry in the header, held until
/// the end of the header shows whether that entry names the document's author
/// (see [`resolve_authors`]).
struct AuthorEntry {
    author: Author,

    /// The value the entry gives the `author` attribute.
    value: String,

    /// Whether the name rebuilt from the author's name parts replaces the
    /// entry's own value as the `author` attribute (see the header parse
    /// loop).
    rebuilds_value: bool,

    /// Whether an `:email:` entry below the `:author:` entry, or a value that
    /// the API locked, has taken over the `email` attribute from the email in
    /// the entry's own value (as in `:author: Jane Doe <jane@example.com>`).
    email_superseded: bool,
}

impl AuthorEntry {
    /// The entry's value, if there is an email in it, for the case where it is
    /// still what the `author` attribute holds when the header ends (see
    /// [`authors_from_attributes`]).
    fn with_email(&self) -> Option<AuthorValue> {
        self.author.email().map(|_| AuthorValue {
            value: self.value.clone(),
            name: self.author.name().to_owned(),
            raw_name: self.author.raw_name().to_owned(),
            gives_email: !self.email_superseded,
        })
    }
}

/// A value with an email in it that an `:author:` entry gives the `author`
/// attribute, and the name in it.
struct AuthorValue {
    value: String,
    name: String,
    raw_name: String,

    /// Whether no `:email:` entry or value from the API replaces the email.
    gives_email: bool,
}

/// Assigns the attributes derived from the header's `:author:` entry — the
/// name parts, the initials, the email carried by the entry's value, the
/// rebuilt `author` name and the combined `authors` — and returns the author
/// the entry describes, with the email the header ends up giving it.
///
/// This mirrors the `author` branch of Asciidoctor's `parse_header_metadata`,
/// which merges the output of `process_authors` over the header's attributes
/// once the header has been read. The derived values therefore replace an
/// explicit `:firstname:`, `:middlename:` or `:lastname:` entry wherever it
/// stands, while a name part the author does not have (the `middlename` of a
/// two-part name) is left as it is.
///
/// `authorinitials` is the exception: it is left as it is when it no longer
/// holds `implicit_authorinitials`, the value it had just after the author
/// line (unset when there is no such line). So an explicit `:authorinitials:`
/// entry survives on either side of the `:author:` entry, as does an entry
/// that unsets the initials below an author line, while an entry above the
/// author line, whose value the line leaves in place, does not.
///
/// This is also where the `author` attribute takes the name rebuilt from the
/// author's name parts (`Ann_Marie Doe` becomes `Ann Marie Doe`). Until then
/// it holds the entry's substituted value, which is what a header line below
/// the entry sees, and it keeps that value when the entry's value is not one
/// that is rebuilt (see the header parse loop).
fn assign_author_entry(
    author_entry: AuthorEntry,
    implicit_authorinitials: &InterpretedValue,
    parser: &mut Parser,
) -> Author {
    let AuthorEntry {
        author,
        rebuilds_value,
        email_superseded,
        ..
    } = author_entry;

    let keeps_authorinitials =
        *parser.attribute_value("authorinitials") != *implicit_authorinitials;

    set_author_metadata_with(std::slice::from_ref(&author), |name, value, _raw| {
        let keeps_value = match name.as_str() {
            "author" => !rebuilds_value,
            "authorinitials" => keeps_authorinitials,
            "email" => email_superseded,
            _ => false,
        };

        if !keeps_value {
            parser.assign_past_lock(&name, InterpretedValue::Value(value.to_owned()));
        }
    });

    author.with_email(attribute_string(parser, "email"))
}

/// Resolves the document's author list.
///
/// When an [`AuthorLine`] is present it is normally authoritative (and has
/// already populated the `author_N` attributes), except that an explicit
/// `:author:` or `:authors:` entry below it, which leaves the attribute
/// holding something other than it held just after the line
/// (see [`ImplicitAuthorValues`]), takes its place. Otherwise the
/// list is reconstructed from document attributes. Either way this mirrors
/// Asciidoctor's `parse_header_metadata` reconciliation, which consults the
/// first of these that is set and stops there:
///
/// 1. the `author` attribute, which stands in for a single author;
/// 2. the `authors` attribute, a semicolon-separated list that is split into
///    individual authors;
/// 3. a contiguous run of indexed `author_N` attributes (`author_1`,
///    `author_2`, …), each of which contributes one author. As in Asciidoctor,
///    only a header with a title line has these consulted.
///
/// It does not matter what set the attribute: the API can, and an AsciiDoc
/// table cell inherits its enclosing document's. A cell with no author line
/// therefore has one author at most, the one the inherited `author` attribute
/// names. A header whose title line a block title demotes (see
/// [`LeadingRun::DemotedTitle`]) names no author at all.
///
/// An attribute that is set to nothing counts as set: an `:author:` entry
/// with no value names no author, and the `authors` and `author_N` attributes
/// are not consulted in its place. Below an author line, that leaves the
/// line's authors as they are.
///
/// In each case the email is taken from the companion `email`/`email_N`
/// attribute, reflecting its final value.
///
/// This is also where the derived author attributes are populated
/// (`firstname`, `authorinitials`, the `authors` list, the per-author
/// `author_N` companions, …), so that references such as `{firstname}`
/// resolve, matching Asciidoctor's `process_authors` (see issue #718). They
/// follow from the attributes the header ends with, and never from an entry
/// that a later one unset or replaced.
///
/// `author_entry` is the author already parsed from the latest `:author:`
/// entry, if that entry names one (see the header parse loop); it is reused
/// rather than re-parsing the HTML-encoded stored value.
///
/// The `authorinitials` of `implicit` decide whether an `:author:` entry
/// assigns its own initials (see [`assign_author_entry`]).
///
/// `title_line` is what became of the document's title line, if it has one.
///
/// `author_texts` holds what the last header line to assign each author
/// attribute gave it, by the name of the attribute.
///
/// The result says where the list came from, which decides whether the end of
/// the header assigns `authorcount` (see [`Header::parse`]).
fn resolve_authors(
    author_line: Option<&AuthorLine>,
    implicit: &ImplicitAuthorValues,
    author_entry: Option<AuthorEntry>,
    title_line: TitleLine,
    author_texts: &HashMap<String, AuthorAttributeText>,
    parser: &mut Parser,
) -> ResolvedAuthors {
    // The value of the attribute with the given name, with its raw form if a
    // header line gave it that value.
    let author_text_of = |name: &str, value: String| {
        author_texts
            .get(name)
            .filter(|text| text.value() == value)
            .cloned()
            .unwrap_or_else(|| AuthorAttributeText::from(value))
    };

    if let Some(author_line) = author_line {
        let line_authors: Vec<Author> = author_line.authors().cloned().collect();

        // An `:author:` entry *below* the author line overrides it: the
        // `author` attribute no longer holds the value it had just after the
        // line (`implicit.author`), so, as in Asciidoctor, the entry describes
        // the document's one author: its name parts replace the line's,
        // `author` takes the rebuilt name, and `authors` follows it too. An
        // entry *above* the line leaves `author` unchanged by the line, so it
        // does not reach here: the name parts stay the line's, and `author`
        // keeps the entry's value as it was written.
        //
        // An entry that sets `author` to nothing overrides the line as well,
        // but names no author: the line's authors stand, and neither an
        // `:authors:` entry nor an `:author_N:` entry is consulted. The
        // exception is a line whose first entry the substitutions left with no
        // name (`{empty}; Jane Doe`): in Asciidoctor that empty name is what
        // the line gave `author`, so such an entry changes nothing.
        if let Some(current) = attribute_text(parser, "author")
            && Some(&current) != implicit.author.as_ref()
            && !(current.is_empty() && author_line.starts_with_an_unnamed_author())
        {
            return match author_entry {
                Some(author_entry) if !current.trim().is_empty() => {
                    ResolvedAuthors::Attributes(vec![assign_author_entry(
                        author_entry,
                        &implicit.authorinitials,
                        parser,
                    )])
                }
                _ => ResolvedAuthors::AuthorLine(line_authors),
            };
        }

        // Reconcile an explicit `:authors:` entry *below* the author line
        // against that line, mirroring Asciidoctor's `parse_header_metadata`.
        // When the `authors` attribute no longer holds the value it had just
        // after the line (`implicit.authors`), the entry *replaces* the
        // implicit list — re-splitting on `;`, updating `authorcount`, and
        // repopulating the derived `author_N` (and per-author name-part)
        // attributes. An unchanged value leaves the implicit list untouched;
        // that includes the value of an entry *above* the line, which the
        // line did not reassign, so such an entry only sets `authors` itself.
        //
        // The `:authors:` path is reconciled first (matching Asciidoctor's
        // precedence: an explicit `:authors:` entry outranks the indexed
        // `:author_N:` entries reconciled just below), even when it names no
        // author: the line's authors then stand, and the indexed entries are
        // not consulted.
        if let Some(authors_value) = attribute_text(parser, "authors")
            && Some(&authors_value) != implicit.authors.as_ref()
        {
            let authors_text = author_text_of("authors", authors_value);

            let Some(authors) = authors_from_authors_attribute(&authors_text, parser) else {
                return ResolvedAuthors::AuthorLine(line_authors);
            };

            // `set_author_metadata` overwrites the derived attributes for
            // the replacement authors but does not clear ones the implicit
            // list set that the replacement does not (a shorter list leaves
            // a stale trailing `author_N`; a replacement author lacking a
            // middle name / email leaves the implicit `middlename` /
            // `email`). This mirrors Asciidoctor's `doc_attrs.update
            // author_metadata` — a merge that overwrites present keys and
            // never deletes absent ones — so `{author_3}` and friends can
            // outlive an `authorcount` that reflects the shorter list. The
            // divergence is Asciidoctor's; see the shrinking-replacement
            // regression test in this module.
            set_author_metadata(parser, &authors);
            return ResolvedAuthors::Attributes(authors);
        }

        // Reconcile explicit indexed `:author_N:` entries against the implicit
        // author line, mirroring the indexed branch of Asciidoctor's
        // `parse_header_metadata`. Each `author_N` attribute whose value still
        // equals the implicit author's name leaves that position untouched; any
        // position whose value differs is overridden.
        // When at least one position was overridden, the reconciled list
        // repopulates the derived attributes — including the combined `authors`
        // string — so `{authors}` and `Document::authors()` reflect the
        // override, not just the individual `author_N` attribute.
        //
        // The indexed `author_N` attributes are only assigned once the implicit
        // line carries two or more authors, so a single-author line has no
        // `author_1` and needs no reconciliation here.
        //
        // Entries that leave no author at all (a lone `:author_1: {empty}`)
        // change nothing: as above, the line's authors stand.
        if attribute_string(parser, "author_1").is_some() {
            let mut reconciled: Vec<Author> = Vec::new();
            let mut any_override = false;
            let mut index = 1;

            loop {
                let name = format!("author_{index}");

                let Some(current) = attribute_string(parser, &name) else {
                    break;
                };

                match line_authors.get(index - 1) {
                    // The position is unchanged from the implicit line: reuse
                    // the already-parsed author so its name partition is
                    // preserved. A multi-word `lastname` such as `het Draeke`
                    // would otherwise be re-split into a middle and last name
                    // by the names-only partitioning below.
                    Some(implicit) if current == implicit.name() => {
                        reconciled.push(implicit.clone());
                    }

                    // The position was overridden (or added beyond the implicit
                    // list): partition the entry value with the names-only
                    // rules, exactly as Asciidoctor does for an
                    // attribute-supplied author.
                    _ => {
                        any_override = true;

                        let text = author_text_of(&name, current);

                        if let Some(author) = Author::parse_attribute_text(&text) {
                            reconciled.push(author);
                        }
                    }
                }

                index += 1;
            }

            if any_override && !reconciled.is_empty() {
                let reconciled = collect_indexed_authors(reconciled.into_iter(), parser);

                set_author_metadata(parser, &reconciled);

                return ResolvedAuthors::Attributes(reconciled);
            }
        }

        // The line's authors stand. When the line counted an author that it
        // does not name — an entry that the substitutions left with no name
        // (`{empty}; Jane Doe`) — Asciidoctor finds that entry's `author_N`
        // attribute changed from what the line gave it, and so takes the
        // authors from the attributes: the count is assigned again, and so are
        // the attributes derived from the authors. The header lines below the
        // author line saw the number of entries, and the header ends with the
        // number of authors.
        if author_line.counted_an_unnamed_author() {
            if !line_authors.is_empty() {
                set_author_metadata(parser, &line_authors);
            }

            return ResolvedAuthors::Attributes(line_authors);
        }

        return ResolvedAuthors::AuthorLine(line_authors);
    }

    if title_line == TitleLine::Demoted {
        return ResolvedAuthors::Attributes(vec![]);
    }

    // An `author` attribute describes a single author — but only while it
    // remains set, which is why the name parts and the rebuilt `author` name
    // wait until here: a later `:author!:` leaves no author to derive them
    // from.
    //
    // An `author` attribute that is set to nothing names no author, and, as
    // in Asciidoctor, it still outranks the `authors` and `author_N`
    // attributes: neither is consulted in its place.
    if let Some(current) = attribute_text(parser, "author") {
        let author_entry = if current.trim().is_empty() {
            None
        } else {
            // A value that no entry in this header supplied is partitioned as
            // it stands.
            author_entry.or_else(|| {
                let text = AuthorAttributeText::from(current);

                Author::parse_attribute_text(&text).map(|author| AuthorEntry {
                    author,
                    value: text.value().to_owned(),
                    rebuilds_value: true,
                    email_superseded: false,
                })
            })
        };

        return ResolvedAuthors::Attributes(
            author_entry
                .map(|entry| assign_author_entry(entry, &implicit.authorinitials, parser))
                .into_iter()
                .collect(),
        );
    }

    // A semicolon-separated `authors` attribute entry contributes one author
    // per entry (Asciidoctor's `process_authors` with `multiple` set). It
    // outranks the `author_N` attributes even when it names no author.
    if let Some(authors_value) = attribute_text(parser, "authors") {
        let authors_text = author_text_of("authors", authors_value);

        let Some(authors) = authors_from_authors_attribute(&authors_text, parser) else {
            return ResolvedAuthors::Attributes(vec![]);
        };

        set_author_metadata(parser, &authors);
        return ResolvedAuthors::Attributes(authors);
    }

    if title_line == TitleLine::Missing {
        return ResolvedAuthors::Attributes(vec![]);
    }

    // Otherwise, walk the indexed `author_N` attributes until one is missing.
    let texts: Vec<AuthorAttributeText> = (1..)
        .map_while(|index| {
            let name = format!("author_{index}");
            attribute_string(parser, &name).map(|value| author_text_of(&name, value))
        })
        .collect();

    let authors = collect_indexed_authors(
        texts.iter().filter_map(Author::parse_attribute_text),
        parser,
    );

    if !authors.is_empty() {
        set_author_metadata(parser, &authors);
    }

    ResolvedAuthors::Attributes(authors)
}

/// Returns the document's authors as its attributes describe them once the
/// header has been read. `resolved` are the ones [`resolve_authors`] settled
/// on, which decide how many there are.
///
/// As in Asciidoctor, whose `Document#authors` reads the attributes, each
/// author is what `{author}`, `{firstname}`, `{email}` and so on resolve to,
/// and a document whose `author` attribute is unset has no authors. The one
/// exception is an `:author:` entry with an email in its value (`author_value`
/// has one): the email stays in the attribute, but is not part of the name.
///
/// `author_texts` gives the raw form of a value that a header line assigned.
fn authors_from_attributes(
    resolved: ResolvedAuthors,
    author_value: Option<AuthorValue>,
    author_texts: &HashMap<String, AuthorAttributeText>,
    parser: &Parser,
) -> Vec<Author> {
    // Authors taken from the attributes assigned their name parts at the end of
    // the header, below every entry. Where an author line's authors stand, the
    // line has left what an entry above it assigned, so any entry that gave an
    // attribute the value it holds did so last.
    let (authors, names_are_latest) = match resolved {
        ResolvedAuthors::AuthorLine(authors) => (authors, false),
        ResolvedAuthors::Attributes(authors) => (authors, true),
    };

    let Some(current) = attribute_text(parser, "author") else {
        return vec![];
    };

    let author_entry_gives_email = author_value.as_ref().is_some_and(|entry| entry.gives_email);

    let entry = author_value.filter(|entry| entry.value == current);

    authors
        .iter()
        .enumerate()
        .map(|(index, author)| {
            let entry = entry
                .as_ref()
                .filter(|_| index == 0 && current != author.name());

            author.read_from_attributes(
                index,
                |name| match entry {
                    Some(entry) if name == "author" => Some(entry.name.clone()),
                    _ => attribute_text(parser, name),
                },
                names_are_latest,
                index == 0 && author_entry_gives_email,
                |name, value| match entry {
                    Some(entry) if name == "author" => Some(entry.raw_name.clone()),
                    _ => author_texts
                        .get(name)
                        .filter(|text| text.value() == value)
                        .map(AuthorAttributeText::raw_value),
                },
            )
        })
        .collect()
}

/// The author list that the end of the header settles on, and where it came
/// from (see [`resolve_authors`]).
enum ResolvedAuthors {
    /// The author line's authors, which no entry below the line replaced. The
    /// line assigned `authorcount` when it was read.
    AuthorLine(Vec<Author>),

    /// The authors that the document's attributes describe, in place of an
    /// author line or of the one that an entry below it replaced. There may be
    /// none.
    Attributes(Vec<Author>),
}

/// What became of the title line (`= Title`) at the top of a document.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum TitleLine {
    /// The line gives the document its title.
    Title,

    /// A block title above the line keeps it from being the document title
    /// (see [`LeadingRun::DemotedTitle`]).
    Demoted,

    /// There is no such line, or it is demoted in a header where neither the
    /// `author` nor the `authors` attribute is set, which has no author either
    /// way.
    Missing,
}

/// Builds the author list described by an `authors` attribute value, splitting
/// it into individual authors (Asciidoctor's `process_authors` with `multiple`
/// set) and attaching each author's companion `email_N`. Returns `None` when
/// the value yields no authors (so the caller can fall through to its next
/// resolution step).
fn authors_from_authors_attribute(
    text: &AuthorAttributeText,
    parser: &Parser,
) -> Option<Vec<Author>> {
    let authors = collect_indexed_authors(
        text.split_authors(parser)
            .iter()
            .filter_map(Author::parse_attribute_text),
        parser,
    );

    if authors.is_empty() {
        None
    } else {
        Some(authors)
    }
}

/// Returns where the header writes the title that its `doctitle` attribute
/// supplies, which is `value`: the value of the last of the header attribute
/// entries `attributes` to give `doctitle` that value. `stored` holds the
/// positions in `attributes` of the `doctitle` entries that stored their
/// value; only those count, since an entry that a lock rejected wrote nothing.
///
/// `None` when no entry does, which is the case for a title that comes from
/// the API.
fn doctitle_value_location<'src>(
    attributes: &[Attribute<'src>],
    stored: &[usize],
    value: &str,
) -> Option<Span<'src>> {
    stored
        .iter()
        .rev()
        .filter_map(|&index| attributes.get(index))
        .find(|attr| matches!(attr.value(), InterpretedValue::Value(entry) if entry == value))
        .and_then(Attribute::raw_value)
}

/// Reads the string value of a document attribute, or `None` when it is unset
/// or set without a value.
fn attribute_string(parser: &Parser, name: &str) -> Option<String> {
    match &*parser.attribute_value(name) {
        InterpretedValue::Value(value) => Some(value.clone()),
        _ => None,
    }
}

/// Reads the text a document attribute holds, or `None` when it is unset. An
/// attribute that is set without a value holds the empty string, which is how
/// Asciidoctor stores one: there the attribute is present all the same, and
/// that is what decides which of `author`, `authors` and `author_N` names the
/// document's authors (see [`resolve_authors`]).
fn attribute_text(parser: &Parser, name: &str) -> Option<String> {
    match &*parser.attribute_value(name) {
        InterpretedValue::Value(value) => Some(value.clone()),
        InterpretedValue::Set => Some(String::new()),
        InterpretedValue::Unset => None,
    }
}

/// Attaches each parsed author's companion `email_N` attribute (`email_1` for
/// the first author, `email_2` for the second, …) so the resolved list carries
/// the emails supplied through separate attribute entries.
fn collect_indexed_authors(authors: impl Iterator<Item = Author>, parser: &Parser) -> Vec<Author> {
    authors
        .enumerate()
        .map(|(idx, author)| {
            author.with_email(attribute_string(parser, &format!("email_{}", idx + 1)))
        })
        .collect()
}

/// The result of building the document title's [`Content`] via
/// [`build_title`], and the recognition diagnostics the build recorded — none
/// of it yet committed to `parser` (see
/// [`commit_title_side_effects`]).
struct BuiltTitle<'src> {
    content: Content<'src>,
    diagnostics: Vec<DeferredWarning>,
}

/// The value the `doctitle` attribute takes from an implicit `= Title` line:
/// the title's source with only the header substitutions (special characters
/// and attribute references) applied, mirroring Asciidoctor's
/// `parse_document_header`, which stores `sub_attributes(sub_specialchars(…))`
/// rather than the converted title. `group` is the header group for that
/// value. The caller also asks for the text with the special characters
/// replaced alone, which is what the attribute holds while the references are
/// resolved.
///
/// This build's diagnostics are discarded: Asciidoctor substitutes these
/// attribute references with `attribute-missing` forced to `skip`, so it never
/// warns about them, and the section-title build, when there is one, reports
/// any missing reference on its own. (`drop` and `drop-line` are not forced to
/// `skip` here, so under those modes a missing reference is dropped from this
/// value too.)
fn doctitle_attribute_value(
    location: Span<'_>,
    group: &SubstitutionGroup,
    parser: &Parser,
) -> String {
    let warnings_before_build = parser.substitution_warnings_len();
    let diagnostics_before_build = parser.builder_diagnostics_len();

    let tree = inline_builder::build_for_group(
        group,
        CowStr::from(location.data()),
        location,
        parser,
        None,
    );

    parser.truncate_substitution_warnings(warnings_before_build);
    let _ = parser.drain_builder_diagnostics_since(diagnostics_before_build);

    inline_builder::fold_html(&tree, &*parser.renderer, &parser.render_context())
}

/// Builds the document title's tree through the `Title` group's
/// substitutions — the same steps as `Normal` — as Asciidoctor applies them
/// when the title is read. Unlike the restricted `Header` group used for
/// author/revision lines, attribute-entry values and the `doctitle`
/// attribute, this renders quotes (formatting), replacements, and inline
/// macros (e.g. `image:`) in the title itself.
///
/// `text` is what the substitutions run over and `location` is where the
/// title is written. For a `= Title` line the two are the same text. For a
/// title that the `doctitle` attribute supplies, `text` is the attribute's
/// value, which is not always the text at `location` (see
/// [`doctitle_value_location`]); the nodes built from it then all describe
/// `location` as a whole.
///
/// This builds and folds the tree exactly as [`SubstitutionGroup::apply`]
/// does, but leaves committing what it found to
/// [`commit_title_side_effects`]: until then, no image/link is registered into
/// the document catalog, no dangerous-link-scheme warning is raised, and no
/// recognition diagnostic (`attribute-missing`, …) reaches `parser`'s
/// warnings. (An anchor's id is never committed at all — see that function's
/// doc comment.)
///
/// A `counter`/`counter2` directive's advance and a footnote's assigned
/// number and catalog entry are not deferred that way:
/// [`SubstitutionStep::AttributeReferences`] and the footnote step write them
/// as part of building the tree itself. So [`Header::parse`] builds a title
/// once the header has been read, and only the title the document ends up
/// with: never a title line that gives way to a `doctitle` attribute value.
///
/// [`SubstitutionGroup::apply`]: crate::content::SubstitutionGroup::apply
/// [`SubstitutionStep::AttributeReferences`]: crate::content::SubstitutionStep::AttributeReferences
fn build_title<'src>(
    text: CowStr<'src>,
    location: Span<'src>,
    parser: &Parser,
) -> BuiltTitle<'src> {
    // Marks matching `SubstitutionGroup::apply`'s own: everything the build
    // records past these points is this build's alone.
    let warnings_before_build = parser.substitution_warnings_len();
    let diagnostics_before_build = parser.builder_diagnostics_len();

    let tree =
        inline_builder::build_for_group(&SubstitutionGroup::Title, text, location, parser, None);

    // Incidental warnings a build can record along the way (e.g., an
    // `Attrlist` parsed out of a match string) are always discarded —
    // mirroring `SubstitutionGroup::apply`'s own unconditional discard of
    // them.
    parser.truncate_substitution_warnings(warnings_before_build);

    // The build's *deliberate* recognition diagnostics, carried separately
    // (see `Parser::record_builder_diagnostic`) for
    // `commit_title_side_effects` to commit.
    let diagnostics = parser.drain_builder_diagnostics_since(diagnostics_before_build);

    let render_context = parser.render_context();
    let text = inline_builder::fold_html(&tree, &*parser.renderer, &render_context);

    // The title's cross-references, and the document state to render them
    // under, are kept the way `SubstitutionGroup::apply` keeps a block's, so
    // the title is resolved once the catalog is complete.
    let mut content = Content::from_span(location);
    content.set_tree_xrefs(&tree, &*parser.renderer, &render_context);
    content.set_rendered(text);
    content.set_inlines(tree);
    content.set_render_snapshot(parser.render_snapshot());

    BuiltTitle {
        content,
        diagnostics,
    }
}

/// Commits a [`build_title`] result as the document title's **authoritative**
/// substitution: carries its recognition diagnostics onto `parser` (in the
/// same order [`SubstitutionGroup::apply`] would) and replays its image and
/// link recognition via [`apply_asset_side_effects`].
///
/// Titles are inline content, never verbatim, so — unlike
/// [`SubstitutionGroup::apply`] — this has no callouts side effect to
/// replay.
///
/// # No id is registered
///
/// Unlike [`SubstitutionGroup::apply`], and like
/// [`SubstitutionGroup::apply_without_ids`] (which a section or block title
/// goes through), this registers none of the ids the title carries: an inline
/// anchor (`[[a]]`, `anchor:a[]`, one in a footnote) stays out of the reference
/// catalog, and so raises no `DuplicateId` warning against a body anchor of
/// the same name. This mirrors
/// Asciidoctor, which never catalogs them: its `parse_section_title` extracts
/// only a *trailing* `[[id]]`, as the document ID (`Header::parse` registers
/// that one itself), it never runs `catalog_inline_anchors` over the title,
/// and converting the title builds the anchor without registering it. So in
/// `= [[a]]T` followed by `<<a>>`, the reference is to an undefined id,
/// rendered `[a]` and reported as a possible invalid reference.
///
/// Returns the committed build's [`Content`] for the header to keep.
///
/// [`SubstitutionGroup::apply`]: crate::content::SubstitutionGroup::apply
/// [`SubstitutionGroup::apply_without_ids`]: crate::content::SubstitutionGroup::apply_without_ids
/// [`apply_asset_side_effects`]: crate::content::inline_builder::apply_asset_side_effects
fn commit_title_side_effects<'src>(built: BuiltTitle<'src>, parser: &Parser) -> Content<'src> {
    parser.push_substitution_warnings(built.diagnostics);

    let content = built.content;
    inline_builder::apply_asset_side_effects(content.inlines(), parser, content.original());
    content
}

impl std::fmt::Debug for Header<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Header")
            .field("title_source", &self.title_source)
            .field("title", &self.title())
            .field("doctitle", &self.doctitle)
            .field("main_title", &self.main_title)
            .field("subtitle", &self.subtitle)
            .field("id", &self.id)
            .field("roles", &self.roles)
            .field("attributes", &DebugSliceReference(&self.attributes))
            .field("author_line", &self.author_line)
            .field("authors", &self.authors)
            .field("revision_line", &self.revision_line)
            .field("comments", &DebugSliceReference(&self.comments))
            .field("source", &self.source)
            .finish()
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::indexing_slicing)]
    #![allow(clippy::panic)]
    #![allow(clippy::unwrap_used)]

    use crate::{
        inlines::{InlineNode, StyleVariant},
        tests::prelude::*,
    };

    #[test]
    fn attributes_iterator_supports_exact_size_double_ended_and_nth() {
        // Exercises the opaque `HeaderAttributes` iterator's full surface:
        // `ExactSizeIterator` (and, through its default `len`, `size_hint`),
        // `DoubleEndedIterator`, and the `nth` override.
        let doc = Parser::default().parse(":alpha: 1\n:bravo: 2\n:charlie: 3\n\nbody\n");
        let header = doc.header();

        // Collect once to learn the order and length without hard-coding a
        // count.
        let names: Vec<_> = header
            .attributes()
            .map(|a| a.name().data().to_string())
            .collect();

        assert!(names.len() >= 3);
        assert_eq!(names.first().map(String::as_str), Some("alpha"));

        assert_eq!(header.attributes().len(), names.len());

        assert_eq!(
            header.attributes().next_back().map(|a| a.name().data()),
            names.last().map(String::as_str),
        );

        assert_eq!(
            header.attributes().nth(1).map(|a| a.name().data()),
            Some("bravo"),
        );
    }

    #[test]
    fn leveloffset_does_not_coerce_an_over_deep_heading_to_the_doctitle() {
        // A marker run deeper than `======` is not a valid heading at all, so
        // even a negative `:leveloffset:` whose shift would drive its effective
        // level to 0 must not coerce it to the document title. It stays body
        // content (which the block parser then reports as exceeding the maximum
        // heading level), leaving the document with no doctitle.
        let doc = Parser::default().parse(":leveloffset: -6\n======= Not A Title");

        assert_eq!(doc.doctitle(), None);
    }

    #[test]
    fn title_applies_full_normal_substitutions() {
        // The document title line goes through the `Title` substitution group
        // (the same steps as `Normal`), not the restricted `Header` group
        // used for author/revision lines — so formatting (quotes) and inline
        // macros (`image:`) render, matching Asciidoctor.
        let doc = Parser::default()
            .parse("= *Document* image:logo.png[] _Title_ image:another-logo.png[another logo]");

        let expected = concat!(
            "<strong>Document</strong> ",
            r#"<span class="image"><img src="logo.png" alt="logo"></span> "#,
            "<em>Title</em> ",
            r#"<span class="image"><img src="another-logo.png" alt="another logo"></span>"#,
        );

        assert_eq!(doc.doctitle(), Some(expected));
        assert_eq!(doc.header().main_title(), Some(expected));
        assert_eq!(doc.header().subtitle(), None);
    }

    #[test]
    fn title_substitutions_apply_before_subtitle_partition() {
        // A subtitle carved out of the (now fully substituted) title retains
        // its own rendered formatting, rather than the literal, unprocessed
        // source it used to keep.
        let doc = Parser::default().parse("= Main Title: *Subtitle*");

        assert_eq!(doc.header().main_title(), Some("Main Title"));
        assert_eq!(doc.header().subtitle(), Some("<strong>Subtitle</strong>"));
    }

    #[test]
    fn author_and_revision_lines_keep_restricted_header_substitutions() {
        // The fuller title substitution is scoped to the title line only:
        // author and revision lines must still see just the restricted
        // `Header` group (special characters, attribute references, and the
        // inline pass macro) — formatting is left as literal, unprocessed
        // text.
        let doc = Parser::default().parse("= Title\n*Jane Smith*\nv1, *2025-09-28*");

        let author_line = doc.header().author_line().unwrap();
        assert_eq!(
            author_line.authors().next().map(|a| a.name().to_string()),
            Some("*Jane Smith*".to_string())
        );

        let revision_line = doc.header().revision_line().unwrap();
        assert_eq!(revision_line.revdate(), "*2025-09-28*");
    }

    #[test]
    fn doctitle_sanitized_strips_rendered_markup_to_plain_text() {
        // Mirrors Ruby Asciidoctor's `Document#doctitle(sanitize: true)`,
        // used for contexts (like the standalone HTML `<title>` element)
        // where markup is not allowed. Relies on the fuller title
        // substitution above: without it there would be no rendered markup
        // (bold, italic, an `<img>` from `image:`) to strip in the first
        // place.
        let doc = Parser::default()
            .parse("= *Document* image:logo.png[] _Title_ image:another-logo.png[another logo]");

        assert_eq!(doc.doctitle_sanitized(), Some("Document Title".to_string()));
    }

    #[test]
    fn doctitle_sanitized_passes_through_plain_title_unchanged() {
        let doc = Parser::default().parse("= Just the Title");

        assert_eq!(doc.doctitle_sanitized(), Some("Just the Title".to_string()));
    }

    #[test]
    fn a_parsed_title_reports_its_tree_alongside_its_text() {
        let doc = Parser::default().parse("= *Document* Title");

        assert_eq!(
            doc.header().title(),
            Some("<strong>Document</strong> Title")
        );

        let tree = doc.header().title_inlines().unwrap();
        assert_eq!(tree.len(), 2);

        let InlineNode::Styled(styled) = &tree[0] else {
            panic!("expected a styled node, got {:?}", tree[0]);
        };

        assert_eq!(styled.variant, StyleVariant::Strong);
        assert!(
            matches!(&styled.children[..], [InlineNode::Text { value, .. }] if value.as_ref() == "Document")
        );
        assert!(matches!(&tree[1], InlineNode::Text { value, .. } if value.as_ref() == " Title"));
    }

    #[test]
    fn a_parsed_title_without_markup_still_reports_its_tree() {
        let doc = Parser::default().parse("= Just the Title");

        assert_eq!(doc.header().title(), Some("Just the Title"));
        assert!(doc.header().title_inlines().is_some());
    }

    #[test]
    fn a_title_resolved_by_a_later_attribute_reports_its_tree() {
        // The title is built once the header has been read, so its tree is
        // the resolved one.
        let doc = Parser::default().parse("= {product} Guide\n:product: Example\n\nBody.");

        assert_eq!(doc.header().title(), Some("Example Guide"));

        let text: String = doc
            .header()
            .title_inlines()
            .unwrap()
            .iter()
            .map(|node| match node {
                InlineNode::Text { value, .. } => value.as_ref(),
                other => panic!("expected only text, got {other:?}"),
            })
            .collect();
        assert_eq!(text, "Example Guide");
    }

    /// The rendered text of each top-level node of the header title's tree.
    fn title_tree(source: &str) -> Vec<String> {
        let doc = Parser::default().parse(source);

        doc.header()
            .title_inlines()
            .unwrap()
            .iter()
            .map(|node| match node {
                InlineNode::Text { value, .. } => value.to_string(),
                other => panic!("expected only text, got {other:?}"),
            })
            .collect()
    }

    #[test]
    fn a_doctitle_entry_below_the_title_reports_its_tree() {
        let source = "= Document Title\n:doctitle: Override";
        let doc = Parser::default().parse(source);

        assert_eq!(doc.header().title(), Some("Override"));
        assert_eq!(title_tree(source), ["Override"]);

        assert_eq!(
            doc.header().title_source().unwrap().data(),
            "Document Title"
        );
    }

    #[test]
    fn a_doctitle_entry_below_the_title_leaves_no_footnote_or_counter_of_the_title_line() {
        // Asciidoctor never converts a title line that an entry replaces, so
        // nothing in it takes effect, whether or not its references resolve
        // at the title line. Each expectation is Asciidoctor 2.0.26's.
        //
        // A footnote in it is not defined: the body's is the first.
        for source in [
            "= T footnote:[x]\n:doctitle: Other\n\nbody footnote:[y]",
            "= {foo} T footnote:[x]\n:doctitle: Other\n:foo: bar\n\nbody footnote:[y]",
        ] {
            let doc = Parser::default().parse(source);

            assert_eq!(doc.header().title(), Some("Other"), "{source:?}");
            assert_eq!(
                doc.child_blocks().last().unwrap().rendered_content(),
                Some(concat!(
                    r##"body <sup class="footnote">[<a id="_footnoteref_1" class="footnote" "##,
                    r##"href="#_footnotedef_1" title="View footnote.">1</a>]</sup>"##,
                )),
                "{source:?}"
            );
            assert_eq!(
                doc.catalog()
                    .footnotes()
                    .iter()
                    .map(|f| f.text.as_str())
                    .collect::<Vec<_>>(),
                ["y"],
                "{source:?}"
            );
        }

        // A counter in it advances once, for the `doctitle` attribute at the
        // title line, and not again for the title.
        for source in [
            "= T {counter:n}\n:doctitle: Other\n\n{n} {doctitle}",
            "= {foo} T {counter:n}\n:doctitle: Other\n:foo: bar\n\n{n} {doctitle}",
        ] {
            assert_eq!(body_text(source), "1 Other", "{source:?}");
        }

        // So a counter in a later header entry carries on from there.
        assert_eq!(
            body_text("= T {counter:n}\n:y: {counter:n}\n:doctitle: Other\n\n{n} {y}"),
            "2 2"
        );
    }

    #[test]
    fn a_doctitle_entry_below_the_title_registers_nothing_from_the_title_line() {
        // An image or a link in a title line that an entry replaces is not
        // cataloged, and an anchor in it is not registered, so the body's
        // anchor with the same ID is no duplicate. Each expectation is
        // Asciidoctor 2.0.26's.
        let doc = Parser::default().with_catalog_assets(true).parse(
            "= [[a]]T image:pic.png[] https://example.org[site]\n:doctitle: Other\n\n[[a]]body",
        );

        assert_eq!(doc.header().title(), Some("Other"));
        assert!(doc.catalog().images().is_empty());
        assert!(doc.catalog().links().is_empty());
        assert!(doc.catalog().contains_id("a"));
        assert!(doc.warnings().next().is_none());
    }

    #[test]
    fn a_doctitle_entry_below_the_title_leaves_a_missing_reference_in_it_unreported() {
        // Each expectation is Asciidoctor 2.0.26's under
        // `attribute-missing=warn`.
        let parser = || {
            Parser::default().with_intrinsic_attribute(
                "attribute-missing",
                "warn",
                ModificationContext::Anywhere,
            )
        };

        // A title line that stands reports the reference it cannot resolve.
        let doc = parser().parse("= T {missing}\n\nbody");
        let warnings: Vec<_> = doc.warnings().map(|w| w.kind.clone()).collect();

        assert_eq!(
            warnings,
            [WarningKind::SkippingReferenceToMissingAttribute {
                name: "missing".to_string()
            }]
        );

        // One that an entry replaces is never substituted, so it does not.
        let doc = parser().parse("= T {missing}\n:doctitle: Other\n\nbody");

        assert_eq!(doc.header().title(), Some("Other"));
        assert!(doc.warnings().next().is_none());
    }

    #[test]
    fn a_doctitle_entry_below_the_title_that_empties_it_keeps_the_parsed_title() {
        // An entry that leaves `doctitle` empty or unset replaces nothing: the
        // title line's title stands, tree included, and the attribute gets
        // back the value the title line gave it, as in Asciidoctor.
        for entry in [":doctitle:", ":!doctitle:", ":doctitle!:"] {
            let doc = Parser::default().parse(&format!("= *Document* Title\n{entry}"));

            assert_eq!(
                doc.header().title(),
                Some("<strong>Document</strong> Title"),
                "{entry}"
            );
            assert!(doc.header().title_inlines().is_some(), "{entry}");
            assert_eq!(
                doc.attribute_value("doctitle"),
                InterpretedValue::Value("*Document* Title"),
                "{entry}"
            );
        }
    }

    #[test]
    fn a_doctitle_entry_above_the_title_reports_its_tree() {
        let source = ":doctitle: Override\n= Document Title";
        let doc = Parser::default().parse(source);

        assert_eq!(doc.header().title(), Some("Override"));
        assert_eq!(title_tree(source), ["Override"]);

        assert_eq!(
            doc.header().title_source().unwrap().data(),
            "Document Title"
        );
    }

    #[test]
    fn a_doctitle_entry_with_no_title_line_has_a_tree_and_no_title_source() {
        let source = ":doctitle: Override\n\nBody.";
        let doc = Parser::default().parse(source);

        assert_eq!(doc.header().title(), Some("Override"));
        assert_eq!(title_tree(source), ["Override"]);
        assert!(doc.header().title_source().is_none());
    }

    #[test]
    fn a_title_from_the_doctitle_attribute_is_converted_as_a_title() {
        // The `doctitle` attribute supplies the title from an entry above the
        // title line, from an entry below it, and from an entry in a header
        // with no title line. Asciidoctor converts that title as it does a
        // title line, and leaves the attribute as the entry wrote it. Each
        // expectation is Asciidoctor's.
        for source in [
            ":doctitle: *Other*\n= T\n\nx{doctitle}x",
            ":doctitle: *Other*\n\nx{doctitle}x",
            "= T\n:doctitle: *Other*\n\nx{doctitle}x",
        ] {
            let doc = Parser::default().parse(source);

            assert_eq!(
                doc.header().title(),
                Some("<strong>Other</strong>"),
                "source: {source:?}"
            );

            assert_eq!(
                doc.doctitle(),
                Some("<strong>Other</strong>"),
                "source: {source:?}"
            );

            assert_eq!(
                rendered_paragraphs(&doc),
                ["x*Other*x"],
                "source: {source:?}"
            );

            assert_eq!(
                doc.attribute_value("doctitle"),
                InterpretedValue::Value("*Other*"),
                "source: {source:?}"
            );

            assert!(doc.warnings().next().is_none(), "source: {source:?}");
        }
    }

    #[test]
    fn a_title_from_the_doctitle_attribute_takes_each_title_substitution() {
        // Each expectation is the title Asciidoctor reports for the document.
        for (value, expected) in [
            ("*Other* & more", "<strong>Other</strong> &amp; more"),
            ("a < b", "a &lt; b"),
            ("Other `code`", "Other <code>code</code>"),
            (
                r#"(C) -- "`q`""#,
                "&#169;&#8201;&#8212;&#8201;&#8220;q&#8221;",
            ),
            (
                "https://example.org[link]",
                r#"<a href="https://example.org">link</a>"#,
            ),
            (
                "image:a.png[]",
                r#"<span class="image"><img src="a.png" alt="a"></span>"#,
            ),
            ("+*lit*+", "*lit*"),
            ("pass:[<b>raw</b>]", "&lt;b&gt;raw&lt;/b&gt;"),
            ("{missing} x", "{missing} x"),
        ] {
            let source = format!(":doctitle: {value}\n\nx");
            let doc = Parser::default().parse(&source);

            assert_eq!(doc.header().title(), Some(expected), "value: {value:?}");
        }
    }

    #[test]
    fn a_title_from_the_doctitle_attribute_keeps_what_the_header_substitutions_wrote() {
        // The attribute's value has been through the header substitutions by
        // the time it becomes the title, so an entity reference that an entry
        // spells out is escaped once and no more: the title is the same text
        // as the attribute, as in Asciidoctor.
        let doc = Parser::default().parse(":doctitle: a &amp; b &lt; c\n\nx{doctitle}x");

        assert_eq!(doc.header().title(), Some("a &amp;amp; b &amp;lt; c"));

        assert_eq!(
            doc.attribute_value("doctitle"),
            InterpretedValue::Value("a &amp;amp; b &amp;lt; c"),
        );
    }

    #[test]
    fn a_title_from_the_doctitle_attribute_resolves_against_the_whole_header() {
        // A reference that the entry could not resolve stays in the attribute
        // and resolves in the title once a later entry defines the attribute.
        // Asciidoctor converts the title only after the header is read, so an
        // attribute that turns on a macro below the entry takes effect too.
        for (source, title, attribute) in [
            ("= T\n:doctitle: {x}\n:x: Y\n\nx", "Y", "{x}"),
            (
                "= T\n:x: Y\n:doctitle: {x} `c`\n\nx",
                "Y <code>c</code>",
                "Y `c`",
            ),
            (
                ":doctitle: kbd:[Ctrl]\n:experimental:\n\nx",
                "<kbd>Ctrl</kbd>",
                "kbd:[Ctrl]",
            ),
        ] {
            let doc = Parser::default().parse(source);

            assert_eq!(doc.header().title(), Some(title), "source: {source:?}");

            assert_eq!(
                doc.attribute_value("doctitle"),
                InterpretedValue::Value(attribute),
                "source: {source:?}"
            );
        }
    }

    #[test]
    fn the_last_doctitle_entry_to_set_a_value_supplies_the_title() {
        // Each expectation is the title Asciidoctor reports for the document.
        for (source, expected) in [
            (
                ":doctitle: A\n= T\n:doctitle: *B*\n\nx",
                "<strong>B</strong>",
            ),
            (
                "= T\n:doctitle: *B*\n:doctitle: C `d`\n\nx",
                "C <code>d</code>",
            ),
            (
                ":doctitle: *A*\n= T\n:!doctitle:\n\nx",
                "<strong>A</strong>",
            ),
            ("= *T*\n:doctitle: *T*\n\nx", "<strong>T</strong>"),
        ] {
            let doc = Parser::default().parse(source);
            assert_eq!(doc.header().title(), Some(expected), "source: {source:?}");
        }
    }

    #[test]
    fn a_title_from_the_doctitle_attribute_splits_into_main_title_and_subtitle() {
        let doc = Parser::default().parse(":doctitle: *Main*: _Sub_\n\nx");

        assert_eq!(
            doc.header().title(),
            Some("<strong>Main</strong>: <em>Sub</em>")
        );

        assert_eq!(doc.header().main_title(), Some("<strong>Main</strong>"));
        assert_eq!(doc.header().subtitle(), Some("<em>Sub</em>"));
    }

    #[test]
    fn a_title_from_the_api_is_converted_as_a_title() {
        // Asciidoctor: `attributes: { 'doctitle' => '*API* & co' }`. The
        // attribute keeps the value the API gave it, which no substitution
        // has touched.
        for source in ["= T\n\nx{doctitle}x", "x{doctitle}x"] {
            let mut parser = parser_with_locked_doctitle(Some("*API* & co"));
            let doc = parser.parse(source);

            assert_eq!(
                doc.header().title(),
                Some("<strong>API</strong> &amp; co"),
                "source: {source:?}"
            );

            assert_eq!(
                rendered_paragraphs(&doc),
                ["x*API* & cox"],
                "source: {source:?}"
            );
        }
    }

    #[test]
    fn a_missing_reference_in_a_doctitle_entry_is_reported_for_the_title_too() {
        // Asciidoctor warns about the reference twice: once when it reads the
        // entry and once when it converts the title.
        let doc = Parser::default().parse(":attribute-missing: warn\n:doctitle: {nope} x\n\nBody.");

        assert_eq!(doc.header().title(), Some("{nope} x"));

        let missing = doc
            .warnings()
            .filter(|warning| {
                matches!(
                    &warning.kind,
                    WarningKind::SkippingReferenceToMissingAttribute { name } if name == "nope"
                )
            })
            .count();

        assert_eq!(missing, 2);
    }

    /// Asserts that the id `id`, which an inline anchor in `header`'s document
    /// title carries, is not registered: a reference to it from the body
    /// renders `[id]` and is reported as a possible invalid reference, and a
    /// body anchor of the same name is its one definition, with no
    /// duplicate-id warning. Both are Asciidoctor's behavior.
    #[track_caller]
    fn assert_title_registers_no_id(header: &str, id: &str) {
        let doc = Parser::default().parse(&format!("{header}\n\n<<{id}>>"));

        assert_eq!(
            rendered_paragraphs(&doc),
            [format!(r##"<a href="#{id}">[{id}]</a>"##)],
            "header: {header:?}"
        );
        assert_eq!(
            doc.warnings()
                .map(|warning| warning.kind.clone())
                .collect::<Vec<_>>(),
            [WarningKind::PossibleInvalidReference {
                target: id.to_owned()
            }],
            "header: {header:?}"
        );

        let doc = Parser::default().parse(&format!("{header}\n\n[[{id}]]b"));

        assert_eq!(
            rendered_paragraphs(&doc),
            [format!(r#"<a id="{id}"></a>b"#)],
            "header: {header:?}"
        );
        assert_eq!(
            doc.catalog().ids().collect::<Vec<_>>(),
            [id],
            "header: {header:?}"
        );
        assert!(doc.warnings().next().is_none(), "header: {header:?}");
    }

    #[test]
    fn an_anchor_in_the_document_title_is_not_registered() {
        // Asciidoctor takes only a trailing `[[id]]` out of the document
        // title, as the document ID, and converts the rest of the title
        // without cataloging the anchors it finds. So a body anchor of the
        // same name is no duplicate, and a reference to the title's anchor is
        // to an undefined id. Each expectation is Asciidoctor's.
        let doc = Parser::default().parse("= [[a]]T\n\n[[a]]body");

        assert_eq!(doc.header().title(), Some(r#"<a id="a"></a>T"#));
        assert_eq!(rendered_paragraphs(&doc), [r#"<a id="a"></a>body"#]);
        assert_eq!(doc.catalog().ids().collect::<Vec<_>>(), ["a"]);
        assert!(doc.warnings().next().is_none());

        let doc = Parser::default().parse("= [[a]]T\n\nsee <<a>>");

        assert_eq!(doc.header().title(), Some(r#"<a id="a"></a>T"#));
        assert_eq!(rendered_paragraphs(&doc), [r##"see <a href="#a">[a]</a>"##]);
        assert!(doc.catalog().is_empty());

        let kinds: Vec<_> = doc.warnings().map(|warning| &warning.kind).collect();

        assert_eq!(
            kinds,
            [&WarningKind::PossibleInvalidReference {
                target: "a".to_owned()
            }]
        );
    }

    #[test]
    fn an_anchor_in_the_document_title_is_not_registered_whichever_title_stands() {
        // Whichever title the document ends up with — the title line's,
        // standing alone, after an entry below that leaves `doctitle` empty
        // or unset, or referencing an attribute that the header defines
        // later; or a title that a `:doctitle:` entry supplies, below, above
        // or instead of the title line — its anchor is not registered, and
        // neither is the anchor of a title line that an entry replaces. Each
        // expectation is Asciidoctor's.
        for (header, title) in [
            ("= [[aid,Old]]Old", r#"<a id="aid"></a>Old"#),
            ("= [[aid,Old]]Old\n:!doctitle:", r#"<a id="aid"></a>Old"#),
            (
                "= [[aid,Old]]Old\n:doctitle: New\n:!doctitle:",
                r#"<a id="aid"></a>Old"#,
            ),
            ("= {x} [[aid,Old]]Old\n:x: Y", r#"Y <a id="aid"></a>Old"#),
            (
                "= [[aid,Old]]Old\n:doctitle: [[aid,New]]New",
                r#"<a id="aid"></a>New"#,
            ),
            (
                "= {x} [[aid,Old]]Old\n:x: Y\n:doctitle: [[aid,New]]New",
                r#"<a id="aid"></a>New"#,
            ),
            (":doctitle: [[aid,New]]New", r#"<a id="aid"></a>New"#),
            (
                ":doctitle: [[aid,New]]New\n= [[aid,Old]]Old",
                r#"<a id="aid"></a>New"#,
            ),
        ] {
            let doc = Parser::default().parse(header);

            assert_eq!(doc.header().title(), Some(title), "header: {header:?}");

            assert_title_registers_no_id(header, "aid");
        }

        // Anchors that the replaced title and the new one carry are both
        // undefined, and each reference to them is reported.
        let doc =
            Parser::default().parse("= [[a1,Old]]Old\n:doctitle: [[a2,New]]New\n\n<<a1>> <<a2>>");

        assert_eq!(
            rendered_paragraphs(&doc),
            [r##"<a href="#a1">[a1]</a> <a href="#a2">[a2]</a>"##]
        );

        let kinds: Vec<_> = doc.warnings().map(|warning| &warning.kind).collect();

        assert_eq!(
            kinds,
            [
                &WarningKind::PossibleInvalidReference {
                    target: "a1".to_owned()
                },
                &WarningKind::PossibleInvalidReference {
                    target: "a2".to_owned()
                }
            ]
        );
    }

    #[test]
    fn no_inline_id_in_the_document_title_is_registered() {
        // An anchor short of the end of the title (and so not the document
        // ID), the `anchor:` macro, an id-carrying `[#x]#…#` span and an
        // anchor in a footnote's text all go unregistered alike. Each
        // expectation is Asciidoctor's.
        for (header, title) in [
            ("= T [[x,Ref]]anch", r#"T <a id="x"></a>anch"#),
            ("= anchor:x[Ref]T", r#"<a id="x"></a>T"#),
            ("= [#x]#T#", r#"<span id="x">T</span>"#),
            (
                "= T footnote:[n [[x]]y]",
                concat!(
                    r#"T <sup class="footnote">[<a id="_footnoteref_1" class="footnote" "#,
                    r##"href="#_footnotedef_1" title="View footnote.">1</a>]</sup>"##,
                ),
            ),
        ] {
            let doc = Parser::default().parse(header);

            assert_eq!(doc.header().title(), Some(title), "header: {header:?}");

            assert_title_registers_no_id(header, "x");
        }
    }

    #[test]
    fn the_document_title_catalogs_its_assets_but_not_its_anchor() {
        // The image and link in the title are cataloged, as Asciidoctor
        // catalogs them when it converts the title; its anchor is not.
        let doc = Parser::default()
            .with_catalog_assets(true)
            .parse("= [[a]]T image:pic.png[] https://example.org[l]\n\n[[a]]b");

        assert_eq!(
            doc.header().title(),
            Some(concat!(
                r#"<a id="a"></a>T "#,
                r#"<span class="image"><img src="pic.png" alt="pic"></span> "#,
                r#"<a href="https://example.org">l</a>"#,
            ))
        );
        assert_eq!(
            doc.catalog()
                .images()
                .iter()
                .map(|i| i.target.as_str())
                .collect::<Vec<_>>(),
            ["pic.png"]
        );
        assert_eq!(doc.catalog().links(), ["https://example.org"]);
        assert_eq!(doc.catalog().ids().collect::<Vec<_>>(), ["a"]);
        assert!(doc.warnings().next().is_none());
    }

    #[test]
    fn a_title_line_that_a_doctitle_entry_replaces_catalogs_no_image() {
        // Asciidoctor converts only the title the document ends up with, so
        // the title line's title catalogs nothing once an entry below
        // replaces it: only the new title's image is cataloged. The second
        // source has a title line that resolves against the finished header.
        // Each expectation is Asciidoctor's.
        for source in [
            "= image:old.png[]Old\n:doctitle: image:new.png[]New\n\nbody",
            "= {x} image:old.png[]Old\n:x: Y\n:doctitle: image:new.png[]New\n\nbody",
        ] {
            let doc = Parser::default().with_catalog_assets(true).parse(source);

            assert_eq!(
                doc.header().title(),
                Some(r#"<span class="image"><img src="new.png" alt="new"></span>New"#),
                "source: {source:?}"
            );
            assert_eq!(
                doc.catalog()
                    .images()
                    .iter()
                    .map(|i| i.target.as_str())
                    .collect::<Vec<_>>(),
                ["new.png"],
                "source: {source:?}"
            );
            assert!(doc.warnings().next().is_none(), "source: {source:?}");
        }
    }

    #[test]
    fn a_title_line_that_stands_catalogs_its_image() {
        // An entry below the title that leaves `doctitle` empty or unset
        // replaces nothing, so the title line's image is cataloged. Each
        // expectation is Asciidoctor's.
        for source in [
            "= image:old.png[]Old\n\nbody",
            "= image:old.png[]Old\n:!doctitle:\n\nbody",
            "= image:old.png[]Old\n:doctitle: New\n:!doctitle:\n\nbody",
        ] {
            let doc = Parser::default().with_catalog_assets(true).parse(source);

            assert_eq!(
                doc.header().title(),
                Some(r#"<span class="image"><img src="old.png" alt="old"></span>Old"#),
                "source: {source:?}"
            );
            assert_eq!(
                doc.catalog()
                    .images()
                    .iter()
                    .map(|i| i.target.as_str())
                    .collect::<Vec<_>>(),
                ["old.png"],
                "source: {source:?}"
            );
            assert!(doc.warnings().next().is_none(), "source: {source:?}");
        }
    }

    #[test]
    fn a_title_line_that_resolves_lazily_is_not_built_once_replaced() {
        // The counter advances once, for the `doctitle` attribute that the
        // title line assigns, and not a second time for a title that is never
        // converted. The expectation is Asciidoctor's.
        assert_eq!(
            last_paragraph("= {x} Old {counter:c}\n:x: Y\n:doctitle: New\n\nx{c}x"),
            "x1x"
        );
    }

    /// The title of `source`'s document and the value of its `doctitle`
    /// attribute.
    ///
    /// The expectations of the `a_doctitle_entry_*` tests that use this are
    /// Asciidoctor 2.0.26's: `doc.header.title` after `Asciidoctor.load`, and
    /// `doc.attributes['doctitle']`.
    fn assert_title_and_doctitle_attribute(source: &str, title: &str, attribute: &'static str) {
        let doc = Parser::default().parse(source);

        assert_eq!(doc.header().title(), Some(title), "source: {source:?}");
        assert_eq!(
            doc.attribute_value("doctitle"),
            InterpretedValue::Value(attribute),
            "source: {source:?}"
        );
    }

    #[test]
    fn a_doctitle_entry_resolves_what_the_end_of_the_header_assigns() {
        // `authors` follows from the `:author:` entry once the header has
        // been read.
        assert_title_and_doctitle_attribute(
            "= T\n:author: Jane Q Doe\n:doctitle: By {authors}",
            "By Jane Q Doe",
            "By {authors}",
        );

        // So does the first name that the `:author:` entry gives. It is not
        // assigned yet when the `:doctitle:` entry is read, so the attribute
        // keeps the reference.
        assert_title_and_doctitle_attribute(
            "= T\n:author: Jane Q Doe\n:doctitle: {firstname}'s Guide",
            "Jane&#8217;s Guide",
            "{firstname}'s Guide",
        );
    }

    #[test]
    fn a_doctitle_entry_gets_the_title_substitutions_once_its_references_are_resolved() {
        // The author line has assigned `firstname` by the time the entry is
        // read, so the attribute holds the name. The apostrophe is the
        // title's.
        assert_title_and_doctitle_attribute(
            "= T\nJane Q Doe\n:doctitle: {firstname}'s Guide",
            "Jane&#8217;s Guide",
            "Jane's Guide",
        );
    }

    #[test]
    fn a_doctitle_entry_resolves_an_escaped_reference_in_the_title() {
        // The escape is spent on the entry, which leaves the attribute a
        // reference for the title's substitutions to resolve, wherever the
        // attribute it names is defined.
        for source in [
            "= T\n:foo: bar\n:doctitle: \\{foo} Guide",
            "= T\n:doctitle: \\{foo} Guide\n:foo: bar",
        ] {
            assert_title_and_doctitle_attribute(source, "bar Guide", "{foo} Guide");
        }
    }

    #[test]
    fn a_doctitle_entry_with_a_counter_advances_it_once() {
        // The counter advances for the entry. The title is the attribute's
        // value, which has no counter left in it.
        let source = "= T\n:doctitle: Step {counter:n}\n\n{n} {doctitle}";

        assert_title_and_doctitle_attribute(source, "Step 1", "Step 1");
        assert_eq!(body_text(source), "1 Step 1");
    }

    #[test]
    fn a_doctitle_entry_is_formatted_in_the_title_only() {
        assert_title_and_doctitle_attribute(
            "= T\n:doctitle: *Bold* and _em_ Guide",
            "<strong>Bold</strong> and <em>em</em> Guide",
            "*Bold* and _em_ Guide",
        );

        assert_title_and_doctitle_attribute(
            "= T\n:doctitle: Guide(C) -- now... 'quoted' \"`smart`\"",
            "Guide&#169;&#8201;&#8212;&#8201;now&#8230;&#8203; 'quoted' &#8220;smart&#8221;",
            "Guide(C) -- now... 'quoted' \"`smart`\"",
        );

        assert_title_and_doctitle_attribute(
            "= T\n:doctitle: pass:[*raw*] and +*plus*+ and `mono`",
            "*raw* and *plus* and <code>mono</code>",
            "pass:[*raw*] and +*plus*+ and `mono`",
        );
    }

    #[test]
    fn a_doctitle_entry_has_its_inline_macros_converted_in_the_title() {
        assert_title_and_doctitle_attribute(
            "= T\n:doctitle: See https://example.org[the site] and image:logo.png[Logo]",
            concat!(
                r#"See <a href="https://example.org">the site</a> and "#,
                r#"<span class="image"><img src="logo.png" alt="Logo"></span>"#,
            ),
            "See https://example.org[the site] and image:logo.png[Logo]",
        );
    }

    #[test]
    fn a_doctitle_entry_with_a_footnote_defines_it_for_the_title() {
        // The title's footnote is the document's first, ahead of the body's.
        let doc = Parser::default()
            .parse("= T\n:doctitle: Guide footnote:[note]\n\nBody.footnote:[other]");

        assert_eq!(
            doc.header().title(),
            Some(concat!(
                r##"Guide <sup class="footnote">[<a id="_footnoteref_1" class="footnote" "##,
                r##"href="#_footnotedef_1" title="View footnote.">1</a>]</sup>"##,
            ))
        );
        assert_eq!(
            doc.child_blocks().last().unwrap().rendered_content(),
            Some(concat!(
                r##"Body.<sup class="footnote">[<a id="_footnoteref_2" class="footnote" "##,
                r##"href="#_footnotedef_2" title="View footnote.">2</a>]</sup>"##,
            ))
        );
    }

    #[test]
    fn a_doctitle_entry_does_not_escape_special_characters_twice() {
        // The attribute holds the characters escaped. Escaping them again for
        // the title and then restoring the character references, as the
        // title's substitutions do, comes to the same text.
        assert_title_and_doctitle_attribute(
            "= T\n:doctitle: A & B <c>",
            "A &amp; B &lt;c&gt;",
            "A &amp; B &lt;c&gt;",
        );

        // Characters that reach the attribute unescaped, from a passthrough
        // in another attribute here, are escaped for the title. In a title
        // line the same reference would insert them as they are.
        assert_title_and_doctitle_attribute(
            "= T\n:x: pass:[<b>]\n:doctitle: {x} & Guide",
            "&lt;b&gt; &amp; Guide",
            "<b> &amp; Guide",
        );
    }

    #[test]
    fn an_empty_doctitle_entry_supplies_no_title() {
        // Below a title line it leaves the title alone.
        assert_title_and_doctitle_attribute("= T\n:doctitle:", "T", "T");

        // On its own it is no title at all.
        let doc = Parser::default().parse(":doctitle:\n\nBody.");

        assert_eq!(doc.header().title(), None);
        assert!(doc.header().title_inlines().is_none());
    }

    #[test]
    fn a_doctitle_entry_is_partitioned_after_its_substitutions() {
        let doc = Parser::default().parse("= T\n:doctitle: Main: *Sub*");

        assert_eq!(doc.header().title(), Some("Main: <strong>Sub</strong>"));
        assert_eq!(doc.header().main_title(), Some("Main"));
        assert_eq!(doc.header().subtitle(), Some("<strong>Sub</strong>"));

        // The subtitle can come from a reference that the title resolves, and
        // the separator from an entry further down.
        let doc = Parser::default()
            .parse("= T\n:doctitle: Main - {foo}\n:title-separator: {sp}-\n:foo: Sub");

        assert_eq!(doc.header().title(), Some("Main - Sub"));
        assert_eq!(doc.header().main_title(), Some("Main"));
        assert_eq!(doc.header().subtitle(), Some("Sub"));
    }

    #[test]
    fn a_title_entry_beside_a_doctitle_entry_is_the_doctitle_as_it_stands() {
        // `:title:` takes the place of the title in `doctitle()` with the
        // value its entry gave it, which gets no title substitutions. The
        // header's own title is still the `:doctitle:` entry's.
        let doc = Parser::default()
            .parse("= T\n:doctitle: {foo} *Guide*\n:title: _The_ {foo} Title\n:foo: bar");

        assert_eq!(doc.header().title(), Some("bar <strong>Guide</strong>"));
        assert_eq!(doc.doctitle(), Some("_The_ {foo} Title"));
    }

    #[test]
    fn a_doctitle_entry_warns_again_about_a_reference_still_missing_in_the_title() {
        // Asciidoctor logs the missing attribute twice as well: once for the
        // entry and once for the title.
        let doc =
            Parser::default().parse("= T\n:attribute-missing: warn\n:doctitle: Café {undefined}");

        assert_eq!(doc.header().title(), Some("Café {undefined}"));

        let warnings: Vec<_> = doc.warnings().collect();
        assert_eq!(warnings.len(), 2);

        for warning in warnings {
            assert_eq!(
                warning.kind,
                WarningKind::SkippingReferenceToMissingAttribute {
                    name: "undefined".to_string()
                },
            );
            assert_eq!(
                warning.location,
                Span {
                    data: "{undefined}",
                    line: 3,
                    col: 17,
                    offset: 46,
                },
            );
        }
    }

    #[test]
    fn a_doctitle_entry_is_what_a_reference_to_the_document_shows() {
        // As for a title line, the reference shows the title, not the
        // attribute.
        assert_eq!(
            body_text("= Doc\n:doctitle: {firstname}'s *Guide*\n:firstname: Jane\n\n<<#>>"),
            r##"<a href="#">Jane&#8217;s <strong>Guide</strong></a>"##
        );

        // A reference by the document's ID shows the same title.
        assert_eq!(
            body_text("[[top]]\n= T\n:doctitle: *Other* {foo}\n:foo: bar\n\n<<top>>"),
            r##"<a href="#top"><strong>Other</strong> bar</a>"##
        );
    }

    #[test]
    fn title_inlines_from_a_doctitle_entry_are_located_in_its_value() {
        // The title's text is the entry's value as written, so each node
        // points at its own part of it.
        let doc = Parser::default().parse("= T\n:doctitle: An *Other* one\n\nBody.");
        let tree = doc.header().title_inlines().unwrap();

        assert_eq!(tree.len(), 3);

        let InlineNode::Styled(styled) = &tree[1] else {
            panic!("expected a styled node, got {:?}", tree[1]);
        };

        assert_eq!(styled.variant, StyleVariant::Strong);

        assert_eq!(
            styled.location,
            Span {
                data: "*Other*",
                line: 2,
                col: 15,
                offset: 18,
            },
        );
    }

    #[test]
    fn title_inlines_from_a_substituted_doctitle_entry_span_its_value() {
        // The header substitutions rewrote the entry's value, so the title's
        // text is not the text at any one place in it: each node reports the
        // whole value.
        let doc = Parser::default().parse(":x: An\n:doctitle: {x} *Other*\n\nBody.");
        let tree = doc.header().title_inlines().unwrap();

        assert_eq!(doc.header().title(), Some("An <strong>Other</strong>"));
        assert_eq!(tree.len(), 2);

        let InlineNode::Styled(styled) = &tree[1] else {
            panic!("expected a styled node, got {:?}", tree[1]);
        };

        assert_eq!(
            styled.location,
            Span {
                data: "{x} *Other*",
                line: 2,
                col: 12,
                offset: 18,
            },
        );
    }

    #[test]
    fn title_inlines_from_the_api_sit_at_the_start_of_the_header() {
        // No entry wrote this title, so there is nowhere in the document to
        // point at.
        let mut parser = parser_with_locked_doctitle(Some("An *API* one"));
        let doc = parser.parse("= T\n:doctitle: Entry\n\nBody.");
        let tree = doc.header().title_inlines().unwrap();

        assert_eq!(doc.header().title(), Some("An <strong>API</strong> one"));
        assert_eq!(tree.len(), 3);

        let InlineNode::Styled(styled) = &tree[1] else {
            panic!("expected a styled node, got {:?}", tree[1]);
        };

        assert_eq!(
            styled.location,
            Span {
                data: "",
                line: 1,
                col: 1,
                offset: 0,
            },
        );
    }

    #[test]
    fn title_inlines_from_the_api_pass_over_an_entry_the_lock_rejected() {
        // The lock rejects an entry even when its value is the API's to the
        // letter, so that entry wrote nothing either, above the title line or
        // below it. Asciidoctor: `attributes: { 'doctitle' => '*X* {foo}' }`.
        for source in [
            "= T\n:doctitle: *X* {foo}\n:foo: bar",
            ":doctitle: *X* {foo}\n= T\n:foo: bar",
        ] {
            let doc = parser_with_locked_doctitle(Some("*X* {foo}")).parse(source);

            assert_eq!(
                doc.header().title(),
                Some("<strong>X</strong> bar"),
                "source: {source:?}"
            );
            assert_eq!(
                doc.attribute_value("doctitle"),
                InterpretedValue::Value("*X* {foo}"),
                "source: {source:?}"
            );

            let tree = doc.header().title_inlines().unwrap();

            let InlineNode::Styled(styled) = &tree[0] else {
                panic!("expected a styled node, got {:?}", tree[0]);
            };

            assert_eq!(
                styled.location,
                Span {
                    data: "",
                    line: 1,
                    col: 1,
                    offset: 0,
                },
                "source: {source:?}"
            );
        }
    }

    #[test]
    fn a_title_attribute_entry_does_not_clear_a_parsed_title_tree() {
        // `:title:` overrides the doctitle, not the title line.
        let doc = Parser::default().parse("= Document Title\n:title: Override");

        assert_eq!(doc.header().title(), Some("Document Title"));
        assert_eq!(doc.doctitle(), Some("Override"));
        assert!(doc.header().title_inlines().is_some());
    }

    #[test]
    fn a_document_with_no_title_reports_neither_text_nor_tree() {
        let doc = Parser::default().parse("Body only.");

        assert_eq!(doc.header().title(), None);
        assert!(doc.header().title_inlines().is_none());
        assert!(doc.header().title_source().is_none());
    }

    #[test]
    fn doctitle_sanitized_is_none_without_a_title() {
        let doc = Parser::default().parse("No title here.");

        assert_eq!(doc.doctitle_sanitized(), None);
    }

    /// A cross reference in the document title is resolved once the whole
    /// document has been parsed, as Asciidoctor converts the title only once
    /// its catalog is complete. The expected values are Asciidoctor 2.0.26's
    /// (`Document#header.title`, `Document#doctitle` with `partition: true`
    /// and `sanitize: true`).
    mod cross_references {
        use crate::{inlines::InlineNode, tests::prelude::*};

        #[test]
        fn a_macro_shows_the_title_of_a_later_section() {
            let doc = Parser::default().parse("= xref:later[]\n\n[#later]\n== Later");
            let header = doc.header();

            assert_eq!(header.title(), Some(r##"<a href="#later">Later</a>"##));
            assert_eq!(header.main_title(), Some(r##"<a href="#later">Later</a>"##));
            assert_eq!(header.subtitle(), None);
            assert_eq!(doc.doctitle(), Some(r##"<a href="#later">Later</a>"##));
            assert_eq!(doc.doctitle_sanitized().as_deref(), Some("Later"));
            assert_eq!(doc.warnings().count(), 0);

            // The tree carries the destination the rendering shows.
            let [InlineNode::Ref(xref)] = header.title_inlines().unwrap() else {
                panic!("expected a cross reference: {:?}", header.title_inlines());
            };
            assert_eq!(
                xref.resolved.as_ref().map(|r| r.href.as_str()),
                Some("#later")
            );
        }

        #[test]
        fn shorthand_references_show_the_target_title_or_their_own_text() {
            let doc =
                Parser::default().parse("= <<later>> and <<later,Shown>>\n\n[#later]\n== Later");

            assert_eq!(
                doc.header().title(),
                Some(r##"<a href="#later">Later</a> and <a href="#later">Shown</a>"##)
            );
            assert_eq!(doc.doctitle_sanitized().as_deref(), Some("Later and Shown"));
        }

        #[test]
        fn a_reference_to_an_earlier_block_shows_its_reftext() {
            let doc = Parser::default().parse("= Doc <<p>>\n\n[[p,Para Text]]\nPara.");

            assert_eq!(
                doc.header().title(),
                Some(r##"Doc <a href="#p">Para Text</a>"##)
            );
        }

        #[test]
        fn a_reference_to_a_section_with_reftext_shows_the_reftext() {
            let doc =
                Parser::default().parse("= Doc <<later>>\n\n[#later,reftext=Custom]\n== Later");

            assert_eq!(
                doc.header().title(),
                Some(r##"Doc <a href="#later">Custom</a>"##)
            );
        }

        #[test]
        fn empty_reference_text_falls_back_to_the_target_title() {
            let doc = Parser::default().parse("= Doc <<later,>>\n\n[#later]\n== Later");

            assert_eq!(
                doc.header().title(),
                Some(r##"Doc <a href="#later">Later</a>"##)
            );
        }

        #[test]
        fn a_reference_inside_formatting_resolves() {
            let doc =
                Parser::default().parse("= *<<later>>* and _xref:later[]_\n\n[#later]\n== Later");

            assert_eq!(
                doc.header().title(),
                Some(concat!(
                    r##"<strong><a href="#later">Later</a></strong> and "##,
                    r##"<em><a href="#later">Later</a></em>"##,
                ))
            );
            assert_eq!(doc.doctitle_sanitized().as_deref(), Some("Later and Later"));
        }

        #[test]
        fn an_unknown_target_is_bracketed_and_reported() {
            let doc = Parser::default().parse("= <<nope>> Title\n\n== Intro");

            assert_eq!(
                doc.header().title(),
                Some(r##"<a href="#nope">[nope]</a> Title"##)
            );
            assert_eq!(doc.doctitle_sanitized().as_deref(), Some("[nope] Title"));

            let warnings: Vec<_> = doc.warnings().collect();
            assert_eq!(warnings.len(), 1);
            assert_eq!(
                warnings[0].kind,
                WarningKind::PossibleInvalidReference {
                    target: "nope".to_owned()
                }
            );
            assert_eq!(warnings[0].location.line(), 1);
        }

        #[test]
        fn a_reference_in_the_subtitle_resolves() {
            let doc = Parser::default().parse("= Main: <<later>>\n\n[#later]\n== Later");
            let header = doc.header();

            assert_eq!(
                header.title(),
                Some(r##"Main: <a href="#later">Later</a>"##)
            );
            assert_eq!(header.main_title(), Some("Main"));
            assert_eq!(header.subtitle(), Some(r##"<a href="#later">Later</a>"##));
            assert_eq!(doc.subtitle(), Some(r##"<a href="#later">Later</a>"##));
            assert_eq!(doc.doctitle_sanitized().as_deref(), Some("Main: Later"));
        }

        #[test]
        fn a_reference_in_the_main_title_resolves() {
            let doc = Parser::default().parse("= <<later>>: Sub\n\n[#later]\n== Later");
            let header = doc.header();

            assert_eq!(header.main_title(), Some(r##"<a href="#later">Later</a>"##));
            assert_eq!(header.subtitle(), Some("Sub"));
            assert_eq!(doc.doctitle_sanitized().as_deref(), Some("Later: Sub"));
        }

        #[test]
        fn a_separator_set_below_the_title_partitions_the_resolved_title() {
            let doc = Parser::default()
                .parse("= A | <<later>>\n:title-separator: |\n\n[#later]\n== Later");
            let header = doc.header();

            assert_eq!(header.title(), Some(r##"A | <a href="#later">Later</a>"##));
            assert_eq!(header.main_title(), Some("A "));
            assert_eq!(header.subtitle(), Some(r##"<a href="#later">Later</a>"##));
            assert_eq!(doc.doctitle_sanitized().as_deref(), Some("A | Later"));
        }

        #[test]
        fn a_title_entry_still_overrides_the_doctitle() {
            let doc =
                Parser::default().parse("= Doc <<later>>\n:title: Over\n\n[#later]\n== Later");

            assert_eq!(
                doc.header().title(),
                Some(r##"Doc <a href="#later">Later</a>"##)
            );
            assert_eq!(doc.doctitle(), Some("Over"));
            assert_eq!(doc.doctitle_sanitized().as_deref(), Some("Over"));
        }

        #[test]
        fn a_reference_in_a_title_footnote_resolves() {
            let doc =
                Parser::default().parse("= Doc footnote:[See <<later>>.]\n\n[#later]\n== Later");

            assert_eq!(doc.doctitle_sanitized().as_deref(), Some("Doc [1]"));

            let footnotes = doc.catalog().footnotes();
            assert_eq!(footnotes.len(), 1);
            assert_eq!(footnotes[0].text, r##"See <a href="#later">Later</a>."##);
        }

        #[test]
        fn a_title_from_a_doctitle_entry_resolves_its_references() {
            // Asciidoctor 2.0.26 gives each of these titles, and `<<#>>`
            // shows it with the anchor's tags dropped.
            for (source, title, sanitized) in [
                (
                    "= T\n:doctitle: xref:later[]\n\nSee <<#>>.\n\n[#later]\n== Later",
                    r##"<a href="#later">Later</a>"##,
                    "Later",
                ),
                (
                    ":doctitle: Doc <<later>>\n\nSee <<#>>.\n\n[#later]\n== Later",
                    r##"Doc <a href="#later">Later</a>"##,
                    "Doc Later",
                ),
            ] {
                let doc = Parser::default().parse(source);

                assert_eq!(doc.header().title(), Some(title), "{source:?}");
                assert_eq!(doc.doctitle(), Some(title));
                assert_eq!(doc.doctitle_sanitized().as_deref(), Some(sanitized));
                assert_eq!(
                    rendered_paragraphs(&doc),
                    [format!(r##"See <a href="#">{sanitized}</a>."##)]
                );
            }
        }

        #[test]
        fn an_unknown_target_in_a_title_footnote_is_reported_once() {
            // Asciidoctor logs `possible invalid reference: nope` once.
            let doc = Parser::default().parse("= Doc footnote:[See <<nope>>.]\n\nBody.");

            assert_eq!(
                doc.catalog().footnotes()[0].text,
                r##"See <a href="#nope">[nope]</a>."##
            );

            let warnings: Vec<_> = doc.warnings().collect();
            assert_eq!(warnings.len(), 1);
            assert_eq!(
                warnings[0].kind,
                WarningKind::PossibleInvalidReference {
                    target: "nope".to_owned()
                }
            );
        }

        #[test]
        fn a_reference_to_another_document_keeps_its_destination() {
            let doc = Parser::default().parse("= Doc xref:other.adoc[]\n\ntext");

            assert_eq!(
                doc.header().title(),
                Some(r#"Doc <a href="other.html">other.html</a>"#)
            );
            assert_eq!(doc.doctitle_sanitized().as_deref(), Some("Doc other.html"));
            assert_eq!(doc.warnings().count(), 0);
        }
    }

    #[test]
    fn impl_clone() {
        // Silly test to mark the #[derive(...)] line as covered.
        let mut parser = Parser::default();

        let h1 = crate::document::Header::parse(crate::Span::new("= Title"), &mut parser)
            .unwrap_if_no_warnings();
        let h2 = h1.clone();

        assert_eq!(h1, h2);
    }

    #[test]
    fn only_title() {
        let mut parser = Parser::default();
        let mi = crate::document::Header::parse(crate::Span::new("= Just the Title"), &mut parser)
            .unwrap_if_no_warnings();

        assert_eq!(
            mi.item,
            Header {
                title_source: Some(Span {
                    data: "Just the Title",
                    line: 1,
                    col: 3,
                    offset: 2,
                }),
                title: Some("Just the Title"),
                attributes: &[],
                author_line: None,
                revision_line: None,
                comments: &[],
                source: Span {
                    data: "= Just the Title",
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
                col: 17,
                offset: 16
            }
        );
    }

    #[test]
    fn trims_leading_spaces_in_title() {
        // This is totally a judgement call on my part. As far as I can tell,
        // the language doesn't describe behavior here.
        let mut parser = Parser::default();
        let mi =
            crate::document::Header::parse(crate::Span::new("=    Just the Title"), &mut parser)
                .unwrap_if_no_warnings();

        assert_eq!(
            mi.item,
            Header {
                title_source: Some(Span {
                    data: "Just the Title",
                    line: 1,
                    col: 6,
                    offset: 5,
                }),
                title: Some("Just the Title"),
                attributes: &[],
                author_line: None,
                revision_line: None,
                comments: &[],
                source: Span {
                    data: "=    Just the Title",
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
                col: 20,
                offset: 19
            }
        );
    }

    #[test]
    fn trims_trailing_spaces_in_title() {
        let mut parser = Parser::default();
        let mi =
            crate::document::Header::parse(crate::Span::new("= Just the Title   "), &mut parser)
                .unwrap_if_no_warnings();

        assert_eq!(
            mi.item,
            Header {
                title_source: Some(Span {
                    data: "Just the Title",
                    line: 1,
                    col: 3,
                    offset: 2,
                }),
                title: Some("Just the Title"),
                attributes: &[],
                author_line: None,
                revision_line: None,
                comments: &[],
                source: Span {
                    data: "= Just the Title",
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
                col: 20,
                offset: 19
            }
        );
    }

    #[test]
    fn title_and_attribute() {
        let mut parser = Parser::default();

        let mi = crate::document::Header::parse(
            crate::Span::new("= Just the Title\n:foo: bar\n\nblah"),
            &mut parser,
        )
        .unwrap_if_no_warnings();

        assert_eq!(
            mi.item,
            Header {
                title_source: Some(Span {
                    data: "Just the Title",
                    line: 1,
                    col: 3,
                    offset: 2,
                }),
                title: Some("Just the Title"),
                attributes: &[Attribute {
                    name: Span {
                        data: "foo",
                        line: 2,
                        col: 2,
                        offset: 18,
                    },
                    value_source: Some(Span {
                        data: "bar",
                        line: 2,
                        col: 7,
                        offset: 23,
                    }),
                    value: InterpretedValue::Value("bar"),
                    source: Span {
                        data: ":foo: bar",
                        line: 2,
                        col: 1,
                        offset: 17,
                    }
                }],
                author_line: None,
                revision_line: None,
                comments: &[],
                source: Span {
                    data: "= Just the Title\n:foo: bar",
                    line: 1,
                    col: 1,
                    offset: 0,
                }
            }
        );

        assert_eq!(
            mi.after,
            Span {
                data: "blah",
                line: 4,
                col: 1,
                offset: 28
            }
        );
    }

    #[test]
    fn title_applies_header_substitutions() {
        let mut parser = Parser::default();

        let mi = crate::document::Header::parse(
            crate::Span::new("= The Title & Some{sp}Nonsense\n:foo: bar\n\nblah"),
            &mut parser,
        )
        .unwrap_if_no_warnings();

        assert_eq!(
            mi.item,
            Header {
                title_source: Some(Span {
                    data: "The Title & Some{sp}Nonsense",
                    line: 1,
                    col: 3,
                    offset: 2,
                }),
                title: Some("The Title &amp; Some Nonsense"),
                attributes: &[Attribute {
                    name: Span {
                        data: "foo",
                        line: 2,
                        col: 2,
                        offset: 32,
                    },
                    value_source: Some(Span {
                        data: "bar",
                        line: 2,
                        col: 7,
                        offset: 37,
                    }),
                    value: InterpretedValue::Value("bar"),
                    source: Span {
                        data: ":foo: bar",
                        line: 2,
                        col: 1,
                        offset: 31,
                    }
                }],
                author_line: None,
                revision_line: None,
                comments: &[],
                source: Span {
                    data: "= The Title & Some{sp}Nonsense\n:foo: bar",
                    line: 1,
                    col: 1,
                    offset: 0,
                }
            }
        );

        assert_eq!(
            mi.after,
            Span {
                data: "blah",
                line: 4,
                col: 1,
                offset: 42
            }
        );
    }

    #[test]
    fn title_with_anchor_and_image_sharing_a_later_defined_reference_catalogs_the_image_once() {
        // Regression test for #1132: an implicit title referencing an
        // attribute defined later in the header used to be built twice, at
        // the title line (still unresolved) and again once the full header was
        // known, and both builds committed their image/link registration,
        // double-entering the document catalog. The title is built once now,
        // once the header has been read, so the image is cataloged once.
        //
        // The build does not register the title's `[[dup]]` anchor, so the
        // body's own `[[dup]]` is its only definition and no duplicate. Each
        // expectation is Asciidoctor's.
        let doc = Parser::default().with_catalog_assets(true).parse(
            "= {project-name} [[dup]] image:pic.png[]\n:project-name: ACME\n\n[[dup]]\ncontent",
        );

        assert_eq!(
            doc.header().doctitle(),
            Some(
                "ACME <a id=\"dup\"></a> <span class=\"image\"><img src=\"pic.png\" alt=\"pic\"></span>"
            )
        );

        assert_eq!(
            doc.catalog()
                .images()
                .iter()
                .map(|i| i.target.as_str())
                .collect::<Vec<_>>(),
            ["pic.png"]
        );

        assert_eq!(doc.catalog().ids().collect::<Vec<_>>(), ["dup"]);
        assert!(doc.warnings().next().is_none());
    }

    #[test]
    fn title_with_counter_and_later_defined_reference_advances_twice() {
        // A title mixing a `counter` directive with a later-defined reference
        // is evaluated twice, as in Asciidoctor: once for the `doctitle`
        // attribute at the title line (`1 {project-name}`), and once for the
        // section title, against the final header state (`2 ACME`).
        let doc =
            Parser::default().parse("= {counter:n} {project-name}\n:project-name: ACME\n\ncontent");

        assert_eq!(doc.header().doctitle(), Some("2 ACME"));
        assert_eq!(
            doc.attribute_value("doctitle"),
            InterpretedValue::Value("1 {project-name}")
        );
        assert_eq!(doc.attribute_value("n"), InterpretedValue::Value("2"));
    }

    #[test]
    fn title_with_footnote_and_later_defined_reference_registers_once() {
        // The header substitutions that compute the `doctitle` attribute do
        // not include macros, and the section title is built only once, from
        // the final header state, so a title mixing a footnote with a
        // later-defined reference defines it once, as Asciidoctor does.
        let doc = Parser::default()
            .parse("= {project-name} footnote:[a note]\n:project-name: ACME\n\ncontent");

        assert_eq!(
            doc.catalog()
                .footnotes()
                .iter()
                .map(|f| f.text.as_str())
                .collect::<Vec<_>>(),
            ["a note"]
        );
    }

    #[test]
    fn title_is_substituted_against_the_header_it_ends_with() {
        // Asciidoctor substitutes the title line when the title is read, by
        // which time the header has been read, even when every reference in
        // it resolves at the title line. The `doctitle` attribute keeps what
        // it was given there. Each expectation is Asciidoctor 2.0.26's.
        let source = ":x: 1\n= T {x}\n:x: 2\n\n{doctitle}";
        let doc = Parser::default().parse(source);

        assert_eq!(doc.header().title(), Some("T 2"));
        assert_eq!(
            doc.attribute_value("doctitle"),
            InterpretedValue::Value("T 1")
        );
        assert_eq!(body_text(source), "T 1");

        // An attribute that a later entry unsets is missing from the title,
        // and reported as such.
        let doc = Parser::default()
            .with_intrinsic_attribute("attribute-missing", "warn", ModificationContext::Anywhere)
            .parse(":x: 1\n= T {x}\n:x!:\n\n{doctitle}");

        assert_eq!(doc.header().title(), Some("T {x}"));
        assert_eq!(
            doc.child_blocks().last().unwrap().rendered_content(),
            Some("T 1")
        );
        assert_eq!(
            doc.warnings().map(|w| w.kind.clone()).collect::<Vec<_>>(),
            [WarningKind::SkippingReferenceToMissingAttribute {
                name: "x".to_string()
            }]
        );

        // So is an attribute that switches on a macro in the title.
        let doc = Parser::default().parse("= T kbd:[Ctrl+C]\n:experimental:\n\nbody");

        assert_eq!(
            doc.header().title(),
            Some(r#"T <span class="keyseq"><kbd>Ctrl</kbd>+<kbd>C</kbd></span>"#)
        );
    }

    #[test]
    fn title_with_counter_advances_after_the_header_entries_below_it() {
        // The title's counter advances for the `doctitle` attribute at the
        // title line and for the title once the header has been read, so an
        // entry below the title line comes between the two. Each expectation
        // is Asciidoctor 2.0.26's.
        let source = "= T {counter:n}\n:y: {counter:n}\n\n{n} {y}";
        let doc = Parser::default().parse(source);

        assert_eq!(doc.header().title(), Some("T 3"));
        assert_eq!(
            doc.attribute_value("doctitle"),
            InterpretedValue::Value("T 1")
        );
        assert_eq!(body_text(source), "3 2");

        let source = "= T {counter:n}\n:y: {n}\n\n{n} {y}";
        let doc = Parser::default().parse(source);

        assert_eq!(doc.header().title(), Some("T 2"));
        assert_eq!(body_text(source), "2 1");
    }

    #[test]
    fn title_is_substituted_after_an_emptied_doctitle_is_put_back() {
        // Asciidoctor puts back a `doctitle` that an entry below the title
        // line empties before it substitutes the title, so the entry makes no
        // difference to a title that references `{doctitle}`.
        let title = |source: &str| {
            Parser::default()
                .parse(source)
                .header()
                .title()
                .map(str::to_owned)
        };

        for source in [
            "= T {doctitle}\n\nbody",
            "= T {doctitle}\n:doctitle:\n\nbody",
            "= T {doctitle}\n:doctitle!:\n\nbody",
        ] {
            assert_eq!(
                title(source).as_deref(),
                Some("T T T {doctitle}"),
                "{source}"
            );
        }
    }

    #[test]
    fn a_reference_to_doctitle_in_the_title_line_resolves_to_the_line_as_written() {
        // Asciidoctor assigns the title line's text to `doctitle` before it
        // resolves the attribute references in that text. (The title itself is
        // substituted later, when `doctitle` has its final value.) Expected
        // values are Asciidoctor 2.0.26's.
        for (source, doctitle, title) in [
            ("= T {doctitle}", "T T {doctitle}", "T T T {doctitle}"),
            ("= {doctitle}", "{doctitle}", "{doctitle}"),
            (
                "= T & {doctitle}",
                "T &amp; T &amp; {doctitle}",
                "T &amp; T &amp; T &amp; {doctitle}",
            ),
            (
                "= *b* {doctitle}",
                "*b* *b* {doctitle}",
                "<strong>b</strong> *b* *b* {doctitle}",
            ),
            (
                ":y: 1\n= T {y} {doctitle}",
                "T 1 T {y} {doctitle}",
                "T 1 T 1 T {y} {doctitle}",
            ),
            // The counter in the text as written does not advance.
            (
                "= T {doctitle} {counter:n}",
                "T T {doctitle} {counter:n} 1",
                "T T T {doctitle} {counter:n} 1 2",
            ),
            // An empty `doctitle` above the line does not stand.
            (
                ":doctitle:\n= T {doctitle}",
                "T T {doctitle}",
                "T T T {doctitle}",
            ),
            // One with a value does, and the line is not read.
            (":doctitle: D\n= T {doctitle}", "D", "D"),
        ] {
            let doc = Parser::default().parse(source);

            assert_eq!(
                doc.attribute_value("doctitle"),
                InterpretedValue::Value(doctitle),
                "{source}"
            );
            assert_eq!(doc.header().title(), Some(title), "{source}");
        }
    }

    #[test]
    fn attribute_without_title() {
        let mut parser = Parser::default();
        let mi = crate::document::Header::parse(crate::Span::new(":foo: bar\n\nblah"), &mut parser)
            .unwrap_if_no_warnings();

        assert_eq!(
            mi.item,
            Header {
                title_source: None,
                title: None,
                attributes: &[Attribute {
                    name: Span {
                        data: "foo",
                        line: 1,
                        col: 2,
                        offset: 1,
                    },
                    value_source: Some(Span {
                        data: "bar",
                        line: 1,
                        col: 7,
                        offset: 6,
                    }),
                    value: InterpretedValue::Value("bar"),
                    source: Span {
                        data: ":foo: bar",
                        line: 1,
                        col: 1,
                        offset: 0,
                    }
                }],
                author_line: None,
                revision_line: None,
                comments: &[],
                source: Span {
                    data: ":foo: bar",
                    line: 1,
                    col: 1,
                    offset: 0,
                }
            }
        );

        assert_eq!(
            mi.after,
            Span {
                data: "blah",
                line: 3,
                col: 1,
                offset: 11
            }
        );
    }

    #[test]
    fn sets_doctitle_attribute() {
        let mut parser = Parser::default();
        let _doc = parser.parse("= Document Title Goes Here");

        assert_eq!(
            parser.attribute_value("doctitle"),
            InterpretedValue::Value("Document Title Goes Here")
        );
    }

    #[test]
    fn doctitle_entry_below_the_title_that_empties_it_is_undone() {
        // A `doctitle` entry below the title line that leaves the attribute
        // empty or unset does not stand: the attribute gets back the value
        // the title line gave it. Each expectation is Asciidoctor's.
        assert_eq!(body_text("= T\n:doctitle:\n\nx{doctitle}x"), "xTx");
        assert_eq!(body_text("= T\n:!doctitle:\n\n{doctitle}"), "T");
        assert_eq!(body_text("= T\n:doctitle!:\n\n{doctitle}"), "T");

        // What an earlier entry assigned does not matter, only what the last
        // one leaves.
        assert_eq!(
            body_text("= T\n:doctitle: Other\n:!doctitle:\n\n{doctitle}"),
            "T"
        );
        assert_eq!(
            body_text("= T\n:doctitle: Other\n:doctitle:\n\nx{doctitle}x"),
            "xTx"
        );
        assert_eq!(
            body_text("= T\n:!doctitle:\n:doctitle: Other\n\n{doctitle}"),
            "Other"
        );

        // The title is the title line's throughout.
        let doc = Parser::default().parse("= T\n:doctitle: Other\n:!doctitle:\n\n{doctitle}");
        assert_eq!(doc.header().title(), Some("T"));
        assert_eq!(doc.doctitle(), Some("T"));
    }

    #[test]
    fn doctitle_restored_after_an_entry_is_the_title_lines_attribute_value() {
        // What comes back is what the title line stored: the title with only
        // the header substitutions applied, not the section title. Each
        // expectation is Asciidoctor's.
        assert_eq!(
            body_text("= *T* & U\n:doctitle:\n\nx{doctitle}x"),
            "x*T* &amp; Ux"
        );

        // A title that waits for an attribute defined below it stored the
        // reference unresolved.
        let source = "= T {x}\n:x: Y\n:!doctitle:\n\nx{doctitle}x";
        assert_eq!(body_text(source), "xT {x}x");
        assert_eq!(
            Parser::default().parse(source).header().title(),
            Some("T Y")
        );

        // An empty value is put back as an empty value, not left unset.
        assert_eq!(body_text("= {empty}\n:!doctitle:\n\nx{doctitle}x"), "xx");
    }

    #[test]
    fn doctitle_entry_below_the_title_is_in_force_for_the_rest_of_the_header() {
        // The attribute is put back once the header ends, so an entry further
        // down the header still sees what the `doctitle` entry left. Each
        // expectation is Asciidoctor's.
        assert_eq!(
            body_text("= T\n:!doctitle:\n:seen: a{doctitle}b\n\n{seen} / {doctitle}"),
            "a{doctitle}b / T"
        );
        assert_eq!(
            body_text("= T\n:doctitle:\n:seen: a{doctitle}b\n\n{seen} / {doctitle}"),
            "ab / T"
        );
    }

    #[test]
    fn doctitle_set_above_the_title_is_restored_after_an_entry_below_it() {
        // A `doctitle` that was set before the title line replaces the title
        // line's title, and is the value an entry below the title gives way
        // to. Each expectation is Asciidoctor's.
        assert_eq!(
            body_text(":doctitle: Other\n= T\n:doctitle:\n\nx{doctitle}x"),
            "xOtherx"
        );
        assert_eq!(
            body_text(":doctitle: Other\n= T\n:!doctitle:\n\n{doctitle}"),
            "Other"
        );

        // So is one that the API set and left open to the document.
        let doc = Parser::default()
            .with_intrinsic_attribute("doctitle", "API", ModificationContext::Anywhere)
            .parse("= T\n:!doctitle:\n\nx{doctitle}x");

        assert_eq!(doc.header().title(), Some("API"));
        assert_eq!(
            doc.child_blocks().last().unwrap().rendered_content(),
            Some("xAPIx")
        );
    }

    #[test]
    fn doctitle_entry_that_empties_it_elsewhere_is_left_alone() {
        // Only an entry below a title line is undone. Above the title line,
        // the line assigns the attribute after the entry anyway; with no title
        // line, there is nothing to put back. Each expectation is
        // Asciidoctor's.
        assert_eq!(body_text(":doctitle:\n= T\n\nx{doctitle}x"), "xTx");
        assert_eq!(body_text(":!doctitle:\n= T\n\n{doctitle}"), "T");
        assert_eq!(
            body_text(":doctitle: Other\n:!doctitle:\n= T\n\n{doctitle}"),
            "T"
        );

        assert_eq!(body_text(":doctitle:\n\nx{doctitle}x"), "xx");
        assert_eq!(body_text(":!doctitle:\n\n{doctitle}"), "{doctitle}");
        assert_eq!(
            body_text(":doctitle: Other\n:!doctitle:\n\n{doctitle}"),
            "{doctitle}"
        );
    }

    #[test]
    fn reference_to_the_document_names_the_title_after_a_doctitle_entry_emptied_it() {
        // A cross reference to the whole document shows the title, which an
        // entry that leaves `doctitle` empty or unset does not take away.
        // Each expectation is Asciidoctor's.
        assert_eq!(
            body_text("= T\n:doctitle:\n\nsee <<#>>"),
            r##"see <a href="#">T</a>"##
        );
        assert_eq!(
            body_text("= T\n:!doctitle:\n\nsee <<#>>"),
            r##"see <a href="#">T</a>"##
        );

        // It is the section title, not the restored attribute's value.
        assert_eq!(
            body_text("= T {x}\n:x: Y\n:!doctitle:\n\nsee <<#>>"),
            r##"see <a href="#">T Y</a>"##
        );

        assert_eq!(
            body_text(":doctitle: Other\n= T\n:!doctitle:\n\nsee <<#>>"),
            r##"see <a href="#">Other</a>"##
        );
    }

    #[test]
    fn sets_author_attributes_from_author_attribute() {
        let mut parser = Parser::default();
        let _doc = parser.parse(":author: John Q. Smith <john@example.com>");

        // Verify that individual author attributes are set.
        assert_eq!(
            parser.attribute_value("firstname"),
            InterpretedValue::Value("John")
        );
        assert_eq!(
            parser.attribute_value("middlename"),
            InterpretedValue::Value("Q.")
        );
        assert_eq!(
            parser.attribute_value("lastname"),
            InterpretedValue::Value("Smith")
        );
        assert_eq!(
            parser.attribute_value("authorinitials"),
            InterpretedValue::Value("JQS")
        );
        assert_eq!(
            parser.attribute_value("email"),
            InterpretedValue::Value("john@example.com")
        );

        // Also verify the original author attribute is still set (with HTML
        // encoding).
        assert_eq!(
            parser.attribute_value("author"),
            InterpretedValue::Value("John Q. Smith &lt;john@example.com&gt;")
        );
    }

    fn body_text(source: &str) -> String {
        let doc = Parser::default().parse(source);
        doc.child_blocks()
            .last()
            .and_then(|b| b.rendered_content())
            .unwrap_or_default()
            .to_string()
    }

    #[test]
    fn author_entry_name_parts_are_substituted() {
        // Asciidoctor partitions the substituted value of an `author` entry, so
        // the special characters are escaped in `author` (#1774, item 5) and in
        // each name part (#1782). The expected values are Asciidoctor's.
        let parts = |entry: &str| {
            body_text(&format!(
                "= T\n:author: {entry}\n\n{{author}} / {{firstname}} / {{middlename}} / {{lastname}}"
            ))
        };

        assert_eq!(
            parts("Tom & Jerry"),
            "Tom &amp; Jerry / Tom / &amp; / Jerry"
        );

        assert_eq!(
            parts("Foo <script>x</script>"),
            "Foo &lt;script&gt;x&lt;/script&gt; / Foo / {middlename} / &lt;script&gt;x&lt;/script&gt;"
        );

        assert_eq!(
            parts("<i>A</i> <b>B</b> C & D"),
            "&lt;i&gt;A&lt;/i&gt; &lt;b&gt;B&lt;/b&gt; C &amp; D / &lt;i&gt;A&lt;/i&gt; / &lt;b&gt;B&lt;/b&gt; / C &amp; D"
        );

        // A value that contains a `<` is rebuilt from its parts like any other.
        assert_eq!(
            parts("Ann_Marie <b>x_y</b>"),
            "Ann Marie &lt;b&gt;x y&lt;/b&gt; / Ann Marie / {middlename} / &lt;b&gt;x y&lt;/b&gt;"
        );

        // An entity in the source is not escaped twice.
        assert_eq!(parts("A &amp; B"), "A &amp; B / A / &amp; / B");
        assert_eq!(
            parts("A &#167; & B"),
            "A &#167; &amp; B / A / &#167; / &amp; B"
        );

        // A macro that makes up the whole value still yields live markup.
        assert_eq!(parts("pass:[<b>A</b> & B]"), "<b>A</b> & B / A / & / B");
    }

    #[test]
    fn author_entry_name_has_rendered_and_raw_values() {
        let doc = Parser::default().parse("= T\n:author: Q & <b>R</b>");
        let author = &doc.authors()[0];

        assert_eq!(author.name(), "Q &amp; &lt;b&gt;R&lt;/b&gt;");
        assert_eq!(author.firstname(), "Q");
        assert_eq!(author.middlename(), Some("&amp;"));
        assert_eq!(author.lastname(), Some("&lt;b&gt;R&lt;/b&gt;"));
        assert_eq!(author.initials(), "Q&&");

        assert_eq!(author.raw_name(), "Q & <b>R</b>");
        assert_eq!(author.raw_firstname(), "Q");
        assert_eq!(author.raw_middlename(), Some("&"));
        assert_eq!(author.raw_lastname(), Some("<b>R</b>"));
    }

    #[test]
    fn author_entry_with_special_characters_keeps_its_inline_email() {
        // Taking an email from an `author` entry is this crate's own (see
        // `email_in_author_entry_follows_the_entry`). The `author` attribute
        // keeps the whole value.
        let doc = Parser::default().parse("= T\n:author: Jane & Co <jane@example.com>");
        let author = &doc.authors()[0];

        assert_eq!(author.name(), "Jane &amp; Co");
        assert_eq!(author.raw_name(), "Jane & Co");
        assert_eq!(author.email(), Some("jane@example.com"));

        assert_eq!(
            doc.attribute_value("author"),
            InterpretedValue::Value("Jane &amp; Co &lt;jane@example.com&gt;")
        );
    }

    #[test]
    fn author_entry_takes_only_an_address_as_its_email() {
        // Text in brackets that is no email address is part of the name
        // (#1781). The expected values are Asciidoctor's.
        let parts = |entry: &str| {
            body_text(&format!(
                "= T\n:org: Acme\n:author: {entry}\n\n{{author}} / {{firstname}} / {{middlename}} / {{lastname}} / {{email}}"
            ))
        };

        assert_eq!(
            parts("Jane Doe <Acme Corp>"),
            "Jane Doe &lt;Acme Corp&gt; / Jane / Doe / &lt;Acme Corp&gt; / {email}"
        );
        assert_eq!(
            parts("Jane Q Public Doe <Acme Corp>"),
            "Jane Q Public Doe &lt;Acme Corp&gt; / Jane / Q / Public Doe &lt;Acme Corp&gt; / {email}"
        );
        assert_eq!(
            parts("Jane <{org}>"),
            "Jane &lt;Acme&gt; / Jane / {middlename} / &lt;Acme&gt; / {email}"
        );

        for text in [
            "https://example.org",
            "https://example.org/@jane",
            "mailto:jd@example.com",
            "@jane",
            "jane@",
            "@jane@example.org",
            "a b@example.org",
            "{nope}",
        ] {
            let doc = Parser::default().parse(&format!("= T\n:author: Jane Doe <{text}>"));
            let author = &doc.authors()[0];
            assert_eq!(author.raw_name(), format!("Jane Doe <{text}>"));
            assert_eq!(author.name(), format!("Jane Doe &lt;{text}&gt;"));
            assert_eq!(author.email(), None);
        }

        // An address is still taken, whatever the length of the name.
        for name in ["Jane", "Jane Q Doe", "Jane Q Public Doe"] {
            let doc = Parser::default().parse(&format!("= T\n:author: {name} <a&b@example.com>"));
            let author = &doc.authors()[0];
            assert_eq!(author.name(), name);
            assert_eq!(author.email(), Some("a&amp;b@example.com"));
        }

        // The author line is not limited to addresses, as in Asciidoctor.
        let doc = Parser::default().parse("= T\nJane Doe <Acme Corp>");
        assert_eq!(doc.authors()[0].email(), Some("Acme Corp"));
    }

    #[test]
    fn indexed_author_entries_keep_bracketed_text_and_strip_tags() {
        // Unescaped brackets in an `author_N` or `authors` value (#1800). The
        // expected values are Asciidoctor's, except where noted.
        let parts = |entries: &str| {
            body_text(&format!(
                "= T\n:b: pass:[<b>Bo</b>]\n{entries}\n\n{{author}} / {{firstname}} / {{middlename}} / {{lastname}} / {{authorinitials}} / {{email}}"
            ))
        };

        for name in ["author_1", "authors"] {
            assert_eq!(
                parts(&format!(":{name}: pass:[Jane <b>Doe</b>]")),
                "Jane <b>Doe</b> / Jane / {middlename} / Doe / JD / {email}"
            );
            assert_eq!(
                parts(&format!(":{name}: Jane Q {{b}}")),
                "Jane Q <b>Bo</b> / Jane / Q / Bo / JQB / {email}"
            );
            assert_eq!(
                parts(&format!(":{name}: pass:[<b>Ann_Marie</b> Doe]")),
                "<b>Ann Marie</b> Doe / Ann Marie / {middlename} / Doe / AD / {email}"
            );

            // Asciidoctor has an empty last name here, and `Doe` as the middle
            // one, because of the space that is left before the brackets. The
            // crate reads the name as it does for an `author` entry.
            for text in ["Acme Corp", "https://example.org", "jd@example.com"] {
                assert_eq!(
                    parts(&format!(":{name}: pass:[Jane Doe <{text}>]")),
                    format!("Jane Doe <{text}> / Jane / {{middlename}} / Doe / JD / {{email}}")
                );
            }
        }

        assert_eq!(
            parts(":author: pass:[Jane Doe <Acme Corp>]"),
            parts(":author_1: pass:[Jane Doe <Acme Corp>]")
        );

        // Each entry of an `authors` value is read on its own, and so is an
        // `author_N` entry below an author line.
        let two = |header: &str| {
            body_text(&format!(
                "= T\n{header}\n\n{{authors}} / {{lastname}} / {{lastname_2}} / {{email_2}}"
            ))
        };

        assert_eq!(
            two(":authors: pass:[Jane <i>Doe</i>; Sam <b>Roe</b>]"),
            "Jane <i>Doe</i>, Sam <b>Roe</b> / Doe / Roe / {email_2}"
        );
        assert_eq!(
            two("Jane Doe; Sam Roe\n:author_2: pass:[Sam <b>Lee</b>]"),
            "Jane Doe, Sam <b>Lee</b> / Doe / Lee / {email_2}"
        );
    }

    #[test]
    fn indexed_author_entries_never_take_an_email() {
        // As in Asciidoctor, however the brackets get into the value. An email
        // comes from the companion entry.
        for entry in [
            ":author_1: pass:[Jane <b>Doe</b> <jd@example.com>]",
            ":authors: pass:[Jane <b>Doe</b> <jd@example.com>]",
            ":full: pass:[Jane <b>Doe</b> <jd@example.com>]\n:author_1: {full}",
        ] {
            let doc = Parser::default().parse(&format!("= T\n{entry}"));
            let author = &doc.authors()[0];
            assert_eq!(author.name(), "Jane <b>Doe</b> <jd@example.com>");
            assert_eq!(author.lastname(), Some("Doe"));
            assert_eq!(author.email(), None);

            let doc = Parser::default().parse(&format!("= T\n{entry}\n:email_1: j@example.org"));
            assert_eq!(doc.authors()[0].email(), Some("j@example.org"));
        }

        let doc = Parser::default().parse("= T\n:author_1: Jane Doe <jd@example.com>");
        let author = &doc.authors()[0];
        assert_eq!(author.name(), "Jane Doe &lt;jd@example.com&gt;");
        assert_eq!(author.lastname(), Some("&lt;jd@example.com&gt;"));
        assert_eq!(author.email(), None);
    }

    #[test]
    fn references_in_an_indexed_author_value_are_not_resolved_again() {
        // The value has had its substitutions, so a reference that a `pass:`
        // macro kept as written stays as written, as in Asciidoctor.
        for name in ["author_1", "authors"] {
            let doc = Parser::default().parse(&format!(
                "= T\n:x: Doe\n:{name}: pass:[Jane {{x}} {{counter:n}}]\n\n{{counter:n}}"
            ));

            assert_eq!(doc.authors()[0].name(), "Jane {x} {counter:n}");
            assert_eq!(doc.authors()[0].middlename(), Some("{x}"));
            assert_eq!(rendered_paragraphs(&doc), ["1"]);
        }
    }

    #[test]
    fn raw_email_is_unescaped_for_an_attribute_entry() {
        // #1801. `raw_email()` is this crate's own, so there is no Asciidoctor
        // value to compare with; `email()` is what Asciidoctor has.
        let emails = |header: &str, index: usize| {
            let doc = Parser::default().parse(&format!("= T\n{header}"));
            let author = &doc.authors()[index];
            (
                author.email().unwrap().to_owned(),
                author.raw_email().unwrap().to_owned(),
            )
        };

        let expected = (
            "a&amp;b@example.com".to_owned(),
            "a&b@example.com".to_owned(),
        );

        for (header, index) in [
            ("Jane Doe <a&b@example.com>", 0),
            (":author: Jane Doe <a&b@example.com>", 0),
            (":author: Jane Doe\n:email: a&b@example.com", 0),
            (":email: a&b@example.com\n:author: Jane Doe", 0),
            (
                ":author: Jane Doe <x@example.com>\n:email: a&b@example.com",
                0,
            ),
            (":author_1: Jane Doe\n:email_1: a&b@example.com", 0),
            (":authors: Jane Doe; Sam Roe\n:email_1: a&b@example.com", 0),
            (":authors: Jane Doe; Sam Roe\n:email_2: a&b@example.com", 1),
            // Below and above an author line, which has an email or not.
            ("Jane Doe\n:email: a&b@example.com", 0),
            ("Jane Doe <x@example.com>\n:email: a&b@example.com", 0),
            (":email: a&b@example.com\nJane Doe <x@example.com>", 0),
            ("Jane Doe; Sam Roe\n:email_2: a&b@example.com", 1),
            // The last entry counts, and a reference has the value it had at
            // the entry.
            (
                ":author: J\n:email: x&y@example.com\n:email: a&b@example.com",
                0,
            ),
            (":x: b\n:author: J\n:email: a&{x}@example.com\n:x: c", 0),
        ] {
            assert_eq!(emails(header, index), expected, "{header:?}");
        }

        // The value of a `pass:` macro has only the substitutions it asks for.
        assert_eq!(
            emails(":author: J\n:email: pass:[a&b@example.com]", 0),
            ("a&b@example.com".to_owned(), "a&b@example.com".to_owned())
        );

        // So has a value from the API.
        let doc = Parser::default()
            .with_intrinsic_attribute("email", "a&b@example.com", ModificationContext::ApiOnly)
            .parse("= T\n:author: J\n:email: c&d@example.com");

        assert_eq!(doc.authors()[0].raw_email(), Some("a&b@example.com"));
    }

    #[test]
    fn finding_the_raw_email_leaves_the_parser_as_it_was() {
        // The references in the entry are resolved twice, but a counter
        // advances only once.
        let doc = Parser::default()
            .parse("= T\n:author: J\n:email: {counter:n}&b@example.com\n\n{counter:n}");

        assert_eq!(doc.authors()[0].email(), Some("1&amp;b@example.com"));
        assert_eq!(doc.authors()[0].raw_email(), Some("1&b@example.com"));
        assert_eq!(rendered_paragraphs(&doc), ["2"]);

        // The expansion budget is spent only once: 8 bytes are enough for the
        // two references here.
        let parse = |source: &str| {
            let mut parser = Parser::default().with_intrinsic_attribute(
                "max-attribute-expansion-size",
                "8",
                ModificationContext::ApiOnly,
            );
            let doc = parser.parse(source);
            let author = doc.authors()[0].clone();
            (
                author.raw_email().unwrap().to_owned(),
                rendered_paragraphs(&doc),
                doc.warnings().count(),
            )
        };

        assert_eq!(
            parse("= T\n:x: abcd\n:author: J\n:email: {x}&@example.com\n\n{x}"),
            ("abcd&@example.com".to_owned(), vec!["abcd".to_owned()], 0)
        );

        // A value that goes over the budget is still reported.
        let (raw_email, _, warnings) =
            parse("= T\n:x: abcdefghi\n:author: J\n:email: {x}&@example.com\n\nbody");
        assert_eq!(raw_email, "{x}&@example.com");
        assert_eq!(warnings, 1);
    }

    #[test]
    fn raw_email_is_that_of_the_entry_that_gives_the_email() {
        // Two sources can give the same email with a different raw form.
        let raw_email = |header: &str| {
            let doc = Parser::default().parse(&format!("= T\n{header}"));
            assert_eq!(doc.authors()[0].email(), Some("a&amp;b@example.com"));
            doc.authors()[0].raw_email().unwrap().to_owned()
        };

        for header in [
            "Jane Doe <a&b@example.com>\n:email: pass:[a&amp;b@example.com]",
            ":email: pass:[a&amp;b@example.com]\nJane Doe <a&b@example.com>",
            ":author: Jane Doe <a&b@example.com>\n:email: pass:[a&amp;b@example.com]",
        ] {
            assert_eq!(raw_email(header), "a&amp;b@example.com", "{header:?}");
        }

        for header in [
            // The email in an `:author:` entry replaces the one above it.
            ":email: pass:[a&amp;b@example.com]\n:author: Jane Doe <a&b@example.com>",
            // An entry that is unset again gives nothing.
            ":email: pass:[a&amp;b@example.com]\n:!email:\nJane Doe <a&b@example.com>",
        ] {
            assert_eq!(raw_email(header), "a&b@example.com", "{header:?}");
        }
    }

    #[test]
    fn a_counter_in_an_author_entry_advances_once() {
        // #1811. The expected values are Asciidoctor's.
        let body = "{author} / {firstname} / {lastname} / {authors} / {n} / {counter:n}";

        for (header, expected) in [
            (
                "= T\n:author: Jane {counter:n}",
                "Jane 1 / Jane / 1 / Jane 1 / 1 / 2",
            ),
            (
                "= T\n:author: {counter:n}_Ann & Co",
                "1 Ann &amp; Co / 1 Ann / Co / 1 Ann &amp; Co / 1 / 2",
            ),
            // The entry that counts is replaced further down.
            (
                "= T\n:author: Jane {counter:n}\n:author: Joe {counter:n:7}",
                "Joe 2 / Joe / 2 / Joe 2 / 2 / 3",
            ),
            // The entry overrides an author line.
            (
                "= T\nBob Roe\n:author: Jane {counter:n:a}",
                "Jane a / Jane / a / Jane a / a / b",
            ),
            (
                "= T\n:authors: Jane {counter:n}; Joe {counter:n}",
                "Jane 1 / Jane / 1 / Jane 1, Joe 2 / 2 / 3",
            ),
        ] {
            assert_eq!(
                body_text(&format!("{header}\n\n{body}")),
                expected,
                "{header:?}"
            );
        }

        // A counter that counts on from a special character counts from its
        // escaped form.
        let doc = Parser::default().parse("= T\n:author: {counter:n:<}{counter:n}");
        assert_eq!(doc.authors()[0].name(), "&lt;&lu;");
        assert_eq!(doc.authors()[0].raw_name(), "&lt;&lu;");
        assert_eq!(doc.attribute_value("author").as_str(), Some("&lt;&lu;"));
    }

    #[test]
    fn an_author_entry_spends_the_expansion_budget_once() {
        // #1811. The entry and the paragraph splice in four bytes each.
        let parse = |limit: &str| {
            let mut parser = Parser::default().with_intrinsic_attribute(
                "max-attribute-expansion-size",
                limit,
                ModificationContext::ApiOnly,
            );

            let doc = parser.parse("= T\n:x: abcd\n:author: {x} & Co\n\n{x}");

            (
                doc.authors()[0].name().to_owned(),
                rendered_paragraphs(&doc),
                doc.warnings().count(),
            )
        };

        assert_eq!(
            parse("8"),
            ("abcd &amp; Co".to_owned(), vec!["abcd".to_owned()], 0)
        );

        assert_eq!(
            parse("7"),
            ("abcd &amp; Co".to_owned(), vec!["{x}".to_owned()], 1)
        );

        assert_eq!(
            parse("3"),
            ("{x} &amp; Co".to_owned(), vec!["{x}".to_owned()], 1)
        );
    }

    #[test]
    fn raw_name_is_unescaped_for_an_attribute_entry() {
        // #1813. The raw accessors are this crate's own, so there is no
        // Asciidoctor output to compare them with.
        let raw = |source: &str| -> Vec<String> {
            Parser::default()
                .parse(source)
                .authors()
                .iter()
                .map(|author| {
                    format!(
                        "{} / {} / {} / {}",
                        author.raw_name(),
                        author.raw_firstname(),
                        author.raw_middlename().unwrap_or("-"),
                        author.raw_lastname().unwrap_or("-"),
                    )
                })
                .collect()
        };

        for (source, expected) in [
            (
                "= T\n:author_1: Tom & Jerry\n:author_2: A&B <x>",
                &["Tom & Jerry / Tom / & / Jerry", "A&B <x> / A&B / - / <x>"][..],
            ),
            // The text of a reference stands as the attribute holds it, and its
            // tags stay out of the name parts.
            (
                "= T\n:b: pass:[<b>Bo</b>]\n:c: C & D\n:author_1: {b} & {c}",
                &["<b>Bo</b> & C &amp; D / Bo / & / C &amp; D"],
            ),
            (
                "= T\n:author_1: AsciiDoc&#174; R&D",
                &["AsciiDoc&#174; R&D / AsciiDoc&#174; / - / R&D"],
            ),
            // An `&amp;` that is written as such is not unescaped.
            ("= T\n:author_1: A&amp;B", &["A&amp;B / A&amp;B / - / -"]),
            // Nor is one that a macro leaves.
            (
                "= T\n:author_1: pass:c[A&B]",
                &["A&amp;B / A&amp;B / - / -"],
            ),
            // An `authors` value is split after it is escaped, as in
            // Asciidoctor.
            (
                "= T\n:authors: A&B C; <x> D <y>; E",
                &[
                    "A&B C / A&B / - / C",
                    "<x> / <x> / - / -",
                    "D <y> / D / - / <y>",
                    "E / E / - / -",
                ],
            ),
            (
                "= T\n:authors: Tom & Jerry",
                &["Tom & / Tom / - / &", "Jerry / Jerry / - / -"],
            ),
            // Below an author line.
            (
                "= T\nJane Doe; Bob Roe\n:author_2: C & D",
                &["Jane Doe / Jane / - / Doe", "C & D / C / & / D"],
            ),
            (
                "= T\nJane Doe\n:authors: A&B; C&D",
                &["A&B / A&B / - / Doe", "C&D / C&D / - / -"],
            ),
            // The name parts of an author line, and those it does not have.
            (
                "= T\nJane Doe\n:firstname: A&B\n:middlename: <M>\n:lastname: C & D",
                &["Jane Doe / A&B / <M> / C & D"],
            ),
            (
                ":firstname: A&B\n= T\nJane Doe",
                &["Jane Doe / A&B / - / Doe"],
            ),
            (
                "= T\nJane Doe; Bob\n:lastname_2: R&D",
                &["Jane Doe / Jane / - / Doe", "Bob / Bob / - / R&D"],
            ),
            (
                "= T\n:author: Jane Doe\n:middlename: A&B",
                &["Jane Doe / Jane / A&B / Doe"],
            ),
            // A part of the author line that outlives its author.
            ("= T\nA & B; Bob\n:author: C&D", &["C&D / C&D / & / B"]),
            // The latest of two sources that give the same value.
            (
                "= T\nJane &Co; Bob\n:lastname: pass:[&amp;Co]",
                &["Jane &Co / Jane / - / &amp;Co", "Bob / Bob / - / -"],
            ),
            (
                "= T\n:lastname: pass:[&amp;Co]\n:author: Jane &Co",
                &["Jane &Co / Jane / - / &Co"],
            ),
            (
                ":firstname: A&B\n:firstname!:\n= T\nJane Doe",
                &["Jane Doe / Jane / - / Doe"],
            ),
        ] {
            assert_eq!(raw(source), expected, "{source:?}");
        }
    }

    #[test]
    fn raw_name_of_a_value_that_is_cut_off() {
        // The attribute holds only the first bytes of `Tom &amp; Jerry &amp;
        // Co`.
        for (limit, name, raw_name) in [
            ("11", "Tom &amp; J", "Tom & J"),
            ("7", "Tom &am", "Tom &"),
            ("40", "Tom &amp; Jerry &amp; Co", "Tom & Jerry & Co"),
        ] {
            let doc = Parser::default()
                .with_intrinsic_attribute(
                    "max-attribute-value-size",
                    limit,
                    ModificationContext::ApiOnly,
                )
                .parse("= T\n:author_1: Tom & Jerry & Co");

            assert_eq!(doc.authors()[0].name(), name);
            assert_eq!(doc.authors()[0].raw_name(), raw_name);
        }
    }

    #[test]
    fn author_entry_name_parts_leave_out_tags_from_a_reference() {
        // The value of a reference to a `pass:` attribute is inserted as it is.
        // Its tags stay in `author`, and are stripped from the name parts. The
        // expected values are Asciidoctor's.
        let parts = |entry: &str| {
            body_text(&format!(
                "= T\n:b: pass:[<b>Bo</b>]\n:link: pass:[<a href=\"u\">Li Nk</a>]\n:author: {entry}\n\n{{author}} / {{firstname}} / {{middlename}} / {{lastname}} / {{authorinitials}}"
            ))
        };

        assert_eq!(
            parts("{b}"),
            "<b>Bo</b> / Bo / {middlename} / {lastname} / B"
        );
        assert_eq!(
            parts("Jane {b}"),
            "Jane <b>Bo</b> / Jane / {middlename} / Bo / JB"
        );
        assert_eq!(
            parts("Jane Q {b} Doe"),
            "Jane Q <b>Bo</b> Doe / Jane / Q / Bo Doe / JQB"
        );
        assert_eq!(
            parts("{link} Doe"),
            "<a href=\"u\">Li Nk</a> Doe / Li / Nk / Doe / LND"
        );

        // Only the reference's tags are stripped. Those written in the entry
        // are text, and stay escaped.
        assert_eq!(
            parts("{b} <script>x</script>"),
            "<b>Bo</b> &lt;script&gt;x&lt;/script&gt; / Bo / {middlename} / &lt;script&gt;x&lt;/script&gt; / B&"
        );
        assert_eq!(
            parts("{b} & <i>x</i> Roe"),
            "<b>Bo</b> &amp; &lt;i&gt;x&lt;/i&gt; Roe / Bo / &amp; / &lt;i&gt;x&lt;/i&gt; Roe / B&&"
        );

        let doc =
            Parser::default().parse("= T\n:b: pass:[<b>Bo</b>]\n:author: {b} & <i>x</i> <b@e.org>");
        let author = &doc.authors()[0];
        assert_eq!(author.name(), "<b>Bo</b> &amp; &lt;i&gt;x&lt;/i&gt;");
        assert_eq!(author.raw_name(), "<b>Bo</b> & <i>x</i>");
        assert_eq!(author.raw_firstname(), "Bo");
        assert_eq!(author.raw_middlename(), Some("&"));
        assert_eq!(author.raw_lastname(), Some("<i>x</i>"));
        assert_eq!(author.email(), Some("b@e.org"));
    }

    #[test]
    fn author_entry_cannot_smuggle_markup_through_a_placeholder() {
        // `partition_entry` stands in noncharacters for special characters. One
        // that the document contains comes out escaped, not as markup.
        let doc = Parser::default().parse("= T\n:author: Jane \u{fdd0}b\u{fdd1}\u{fdd2}");
        let author = &doc.authors()[0];
        assert_eq!(author.name(), "Jane &lt;b&gt;&amp;");
        assert_eq!(author.lastname(), Some("&lt;b&gt;&amp;"));

        let doc = Parser::default().parse("= T\n:author: Jane \u{fdd3}lt;");
        assert_eq!(doc.authors()[0].name(), "Jane &amp;lt;");
    }

    #[test]
    fn author_entry_with_an_unresolved_reference_warns_once() {
        let doc =
            Parser::default().parse("= T\n:attribute-missing: warn\n:author: Jane {nope} <Acme>");
        assert_eq!(doc.warnings().count(), 1);
    }

    #[test]
    fn author_entry_joins_continued_lines() {
        // The lines of a continued value are joined before it is partitioned,
        // so the continuation marker is no part of the name (#1783).
        let parts = |entry: &str| {
            body_text(&format!(
                "= T\n{entry}\n\n{{author}} / {{firstname}} / {{middlename}} / {{lastname}}"
            ))
        };

        assert_eq!(
            parts(":author: Jane \\\nDoe"),
            "Jane Doe / Jane / {middlename} / Doe"
        );
        assert_eq!(
            parts(":author: Jane Q \\\nPublic Doe"),
            "Jane Q Public Doe / Jane / Q / Public Doe"
        );
        assert_eq!(
            parts(":author: Tom + \\\nJerry"),
            "Tom + Jerry / Tom / + / Jerry"
        );
        assert_eq!(
            parts(":org: Acme\n:author: {org} \\\nTeam"),
            "Acme Team / Acme / {middlename} / Team"
        );

        let doc = Parser::default().parse("= T\n:author: Tom & \\\nJerry");
        assert_eq!(doc.authors()[0].name(), "Tom &amp; Jerry");
        assert_eq!(doc.authors()[0].raw_name(), "Tom & Jerry");
    }

    #[test]
    fn author_attribute_turns_underscores_into_spaces() {
        // The `author` attribute is rebuilt from the partitioned name, so the
        // underscores that join a compound name become spaces in it as they
        // do in `firstname` and `lastname` (#1637).
        assert_eq!(
            body_text(
                ":author: Ann_Marie De_La_Cruz\n\n{author} / {firstname} / {lastname} / {authorinitials}"
            ),
            "Ann Marie De La Cruz / Ann Marie / De La Cruz / AD"
        );

        // The same holds for a value that comes from an attribute reference.
        assert_eq!(
            body_text(":n: A_B C\n:author: {n}\n\n{author} / {firstname} / {lastname}"),
            "A B C / A B / C"
        );
    }

    #[test]
    fn author_entry_above_the_author_line_keeps_its_value() {
        // The author line does not reassign an attribute that an entry above
        // it has already set, so `author` keeps the entry's value while the
        // name parts come from the line, as in Asciidoctor (#1672, item 7).
        assert_eq!(
            body_text(
                "= T\n:author: X Y\nZ W\n\n{author} / {firstname} / {lastname} / {authorinitials} / {authors} / {authorcount}"
            ),
            "X Y / Z / W / ZW / Z W / 1"
        );

        // Likewise an `:email:` entry above the line wins over its email.
        assert_eq!(
            body_text("= T\n:email: e@x\nZ W <z@w>\n\n{author} / {email}"),
            "Z W / e@x"
        );

        // An entry that was unset again does not count.
        assert_eq!(
            body_text("= T\n:email: e@x\n:email!:\nZ W <z@w>\n\n{email}"),
            "z@w"
        );
    }

    #[test]
    fn author_entry_below_the_author_line_replaces_it() {
        // An `:author:` entry below the author line overrides the line: the
        // document has the entry's one author, while the line's email stays.
        let doc = Parser::default().parse(
            "= T\nZ W <z@w>\n:author: X Y\n\n{author} / {firstname} / {lastname} / {authorinitials} / {authors} / {email}",
        );

        assert_eq!(
            doc.child_blocks().last().unwrap().rendered_content(),
            Some("X Y / X / Y / XY / X Y / z@w")
        );

        let authors = doc.header().authors();
        assert_eq!(authors.len(), 1);
        assert_eq!(authors[0].name(), "X Y");
        assert_eq!(authors[0].email(), Some("z@w"));
    }

    #[test]
    fn authors_entry_above_the_author_line_sets_authors_only() {
        // The author line does not reassign `authors` either, and what the
        // entry holds is not taken for an entry below the line, which would
        // replace the line's authors. Each expectation is Asciidoctor's.
        let report = "{author} / {firstname} / {authors} / {authorcount} / {author_1}";

        assert_eq!(
            body_text(&format!(
                "= T\n:authors: Entry One; Entry Two\nJane Doe\n\n{report}"
            )),
            "Jane Doe / Jane / Entry One; Entry Two / 1 / {author_1}"
        );

        assert_eq!(
            body_text(&format!(
                "= T\n:authors: Entry One; Entry Two\nJane Doe; Sam Roe\n\n{report}"
            )),
            "Jane Doe / Jane / Entry One; Entry Two / 2 / Jane Doe"
        );

        // An entry equal to the line's own value changes nothing.
        assert_eq!(
            body_text(&format!("= T\n:authors: Jane Doe\nJane Doe\n\n{report}")),
            "Jane Doe / Jane / Jane Doe / 1 / {author_1}"
        );

        // A second entry, below the line, does replace the line's authors.
        assert_eq!(
            body_text(&format!(
                "= T\n:authors: Entry One; Entry Two\nJane Doe\n:authors: Sam Roe\n\n{report}"
            )),
            "Sam Roe / Sam / Sam Roe / 1 / {author_1}"
        );
    }

    #[test]
    fn entry_above_the_revision_line_keeps_its_value() {
        // Like the author line, the revision line does not reassign an
        // attribute that an entry above it has set, as in Asciidoctor.
        let report = "{revnumber} / {revdate} / {revremark}";
        let lines = "Jane Doe\nv1.2, 2024-01-01: Remark";

        assert_eq!(
            body_text(&format!("= T\n:revnumber: 9.9\n{lines}\n\n{report}")),
            "9.9 / 2024-01-01 / Remark"
        );

        assert_eq!(
            body_text(&format!(
                "= T\n:revdate: 1999-09-09\n:revremark: Kept\n{lines}\n\n{report}"
            )),
            "1.2 / 1999-09-09 / Kept"
        );

        // An entry that was unset again does not count.
        assert_eq!(
            body_text(&format!(
                "= T\n:revnumber: 9.9\n:!revnumber:\n{lines}\n\n{report}"
            )),
            "1.2 / 2024-01-01 / Remark"
        );

        // An entry below the line is an ordinary reassignment.
        assert_eq!(
            body_text(&format!("= T\n{lines}\n:revnumber: 9.9\n\n{report}")),
            "9.9 / 2024-01-01 / Remark"
        );

        // The line itself still reports what it says.
        let doc = Parser::default().parse("= T\n:revnumber: 9.9\nJane Doe\nv1.2, 2024-01-01");
        let revision = doc.header().revision_line().unwrap();
        assert_eq!(revision.revnumber(), Some("1.2"));
    }

    #[test]
    fn entry_above_a_header_line_is_known_by_its_stored_name() {
        // An entry names an attribute by the name it is stored under, however
        // the entry spells it, so these entries too are kept, as in
        // Asciidoctor.
        assert_eq!(
            body_text("= T\n:Rev Number: 9.9\nJane Doe\nv1.2\n\n{revnumber}"),
            "9.9"
        );

        assert_eq!(
            body_text("= T\n:First Name: Zed\nJane Doe\n\n{author} / {firstname}"),
            "Jane Doe / Zed"
        );

        // So is the entry that unsets it again.
        assert_eq!(
            body_text("= T\n:Rev Number: 9.9\n:!Rev Number:\nJane Doe\nv1.2\n\n{revnumber}"),
            "1.2"
        );
    }

    #[test]
    fn colon_line_without_a_closing_colon_is_not_an_entry() {
        // An attribute name ends with its line, so a colon on a later line
        // does not turn the lines between into an entry's name.
        let doc = Parser::default().parse(":remark only\n\nbody text: here\n\nlast");

        let texts: Vec<_> = doc
            .child_blocks()
            .filter_map(|b| b.rendered_content())
            .collect();

        assert_eq!(texts, [":remark only", "body text: here", "last"]);
    }

    #[test]
    fn revision_line_cannot_start_with_a_colon() {
        // Asciidoctor's revision-line pattern rejects a line that starts with
        // a colon, so the line is body text and `revremark` stays unset
        // (#1672, item 8).
        let doc = Parser::default().parse("= T\nJohn Doe\n: remark only\n\n{revremark}");

        assert!(doc.header().revision_line().is_none());
        assert!(!doc.is_attribute_set("revremark"));

        let texts: Vec<_> = doc
            .child_blocks()
            .filter_map(|b| b.rendered_content())
            .collect();

        assert_eq!(texts, [": remark only", "{revremark}"]);
    }

    #[test]
    fn authorinitials_entry_is_known_by_its_stored_name() {
        // An entry names an attribute by the name it is stored under, however
        // the entry spells it, so `:Author Initials:` gives `authorinitials`
        // explicitly and an `:author:` entry does not derive the initials
        // again. Each expectation is Asciidoctor's.
        assert_eq!(
            body_text("= T\n:Author Initials: XX\n:author: Jane Doe\n\n{authorinitials}"),
            "XX"
        );

        // An empty value is explicit too.
        assert_eq!(
            body_text("= T\n:Author Initials:\n:author: Jane Doe\n\nx{authorinitials}x"),
            "xx"
        );

        // An entry that was unset again is not.
        assert_eq!(
            body_text(
                "= T\n:Author Initials: XX\n:!Author Initials:\n:author: Jane Doe\n\n{authorinitials}"
            ),
            "JD"
        );
    }

    #[test]
    fn author_entry_is_known_by_its_stored_name() {
        // `:Aut hor:` is an entry for `author`, so the name parts follow from
        // it and it counts as the document's author. Each expectation is
        // Asciidoctor's.
        assert_eq!(
            body_text(
                "= T\n:Aut hor: Jane Q Doe\n\n{author} / {firstname} / {middlename} / {lastname} / {authorinitials} / {authors} / {authorcount}"
            ),
            "Jane Q Doe / Jane / Q / Doe / JQD / Jane Q Doe / 1"
        );

        // The `author` attribute is rebuilt from the name parts, as it is for
        // an entry spelled `:author:`.
        assert_eq!(
            body_text(
                "= T\n:Author.: Ann_Marie De_La_Cruz\n\n{author} / {firstname} / {lastname} / {authorinitials}"
            ),
            "Ann Marie De La Cruz / Ann Marie / De La Cruz / AD"
        );

        // Below the author line, the entry replaces the line's author.
        assert_eq!(
            body_text(
                "= T\nZ W <z@w>\n:Aut hor: X Y\n\n{author} / {firstname} / {lastname} / {authorinitials} / {authors} / {email}"
            ),
            "X Y / X / Y / XY / X Y / z@w"
        );
    }

    #[test]
    fn doctitle_entry_is_known_by_its_stored_name() {
        // `:Doc Title:` is an entry for `doctitle`, so below the title line
        // it overrides the document title, as in Asciidoctor.
        let doc = Parser::default().parse("= T\n:Doc Title: Other\n\n{doctitle}");

        assert_eq!(doc.header().title(), Some("Other"));
        assert_eq!(doc.doctitle(), Some("Other"));

        assert_eq!(
            doc.child_blocks().last().unwrap().rendered_content(),
            Some("Other")
        );
    }

    /// A parser with `doctitle` closed to the document through the API, left
    /// unset (`None`) or given `value`.
    fn parser_with_locked_doctitle(value: Option<&str>) -> Parser {
        match value {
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
        }
    }

    #[test]
    fn title_line_assigns_a_locked_doctitle_and_leaves_it_locked() {
        // A `doctitle` that the API leaves unset or empty, and closes to the
        // document, still takes the title line's title. It stays closed: an
        // entry below the title line, or in the body, does not replace it.
        // Each expectation is Asciidoctor's, for `'doctitle' => nil` and for
        // `'doctitle' => ''`.
        for locked in [None, Some("")] {
            let text = |source: &str| {
                let doc = parser_with_locked_doctitle(locked).parse(source);
                doc.child_blocks()
                    .last()
                    .and_then(|b| b.rendered_content())
                    .unwrap_or_default()
                    .to_owned()
            };

            assert_eq!(text("= T\n\nx{doctitle}x"), "xTx", "{locked:?}");
            assert_eq!(
                text("= T\n:doctitle: Other\n\nx{doctitle}x"),
                "xTx",
                "{locked:?}"
            );
            assert_eq!(
                text("= T\n:!doctitle:\n\nx{doctitle}x"),
                "xTx",
                "{locked:?}"
            );
            assert_eq!(text("= T\n:doctitle:\n\nx{doctitle}x"), "xTx", "{locked:?}");
            assert_eq!(
                text("= T\n\n:doctitle: Body\n\nx{doctitle}x"),
                "xTx",
                "{locked:?}"
            );
            assert_eq!(
                text("= T\n\n:!doctitle:\n\nx{doctitle}x"),
                "xTx",
                "{locked:?}"
            );

            // The rejected entry is not in force for the rest of the header
            // either.
            assert_eq!(
                text(
                    "= T\n:seen: a{doctitle}b\n:doctitle: Other\n:seen2: a{doctitle}b\n\n{seen} {seen2}"
                ),
                "aTb aTb",
                "{locked:?}"
            );

            // The title is the title line's, in a reference to the document
            // as well.
            let doc = parser_with_locked_doctitle(locked).parse("= T\n:doctitle: Other\n\n<<#>>");
            assert_eq!(doc.header().title(), Some("T"), "{locked:?}");
            assert_eq!(doc.doctitle(), Some("T"), "{locked:?}");
            assert_eq!(
                doc.attribute_value("doctitle"),
                InterpretedValue::Value("T"),
                "{locked:?}"
            );
            assert_eq!(
                doc.child_blocks().last().unwrap().rendered_content(),
                Some(r##"<a href="#">T</a>"##),
                "{locked:?}"
            );
        }
    }

    #[test]
    fn entry_for_a_locked_doctitle_is_reported() {
        // Asciidoctor drops the entry silently; this crate says so, as it
        // does for every locked attribute.
        let doc = parser_with_locked_doctitle(None).parse("= T\n:doctitle: Other\n\ntext");

        let kinds: Vec<_> = doc.warnings().map(|warning| &warning.kind).collect();

        assert_eq!(
            kinds,
            [&WarningKind::AttributeValueIsLocked {
                name: "doctitle".to_owned()
            }]
        );
    }

    #[test]
    fn title_line_stores_the_header_substituted_title_in_a_locked_doctitle() {
        // What the title line stores is the same as for an open `doctitle`.
        // The expectation is Asciidoctor's.
        let doc = parser_with_locked_doctitle(None).parse("= *T* {x}\n:x: Y\n\nx{doctitle}x");

        assert_eq!(doc.header().title(), Some("<strong>T</strong> Y"));
        assert_eq!(
            doc.child_blocks().last().unwrap().rendered_content(),
            Some("x*T* {x}x")
        );
    }

    #[test]
    fn locked_doctitle_without_a_title_line_stays_as_the_api_left_it() {
        // With no title line there is nothing to assign, and an entry is
        // rejected. Each expectation is Asciidoctor's.
        for source in ["x{doctitle}x", ":doctitle: Above\n\nx{doctitle}x"] {
            let doc = parser_with_locked_doctitle(None).parse(source);
            assert_eq!(doc.header().title(), None, "{source}");
            assert_eq!(
                doc.child_blocks().last().unwrap().rendered_content(),
                Some("x{doctitle}x"),
                "{source}"
            );

            let doc = parser_with_locked_doctitle(Some("")).parse(source);
            assert_eq!(doc.header().title(), None, "{source}");
            assert_eq!(
                doc.child_blocks().last().unwrap().rendered_content(),
                Some("xx"),
                "{source}"
            );
        }

        // An entry above the title line is rejected too, and the title line
        // then assigns the attribute.
        for locked in [None, Some("")] {
            let doc =
                parser_with_locked_doctitle(locked).parse(":doctitle: Above\n= T\n\nx{doctitle}x");
            assert_eq!(doc.header().title(), Some("T"), "{locked:?}");
            assert_eq!(
                doc.child_blocks().last().unwrap().rendered_content(),
                Some("xTx"),
                "{locked:?}"
            );
        }
    }

    #[test]
    fn title_line_leaves_other_api_modification_contexts_in_place() {
        // The title line's assignment changes the value only, so a `doctitle`
        // that the API closed to the body alone is still closed to it.
        let doc = Parser::default()
            .with_intrinsic_attribute_bool("doctitle", false, ModificationContext::ApiOrHeader)
            .parse("= T\n\n:doctitle: Body\n\nx{doctitle}x");

        assert_eq!(
            doc.child_blocks().last().unwrap().rendered_content(),
            Some("xTx")
        );
    }

    /// The rendered text of the last paragraph of `source`, wherever it is.
    fn last_paragraph(source: &str) -> String {
        let doc = Parser::default().parse(source);
        rendered_paragraphs(&doc).pop().unwrap_or_default()
    }

    #[test]
    fn doctitle_defaults_to_the_title_attribute_without_a_title_line() {
        // A header with no title line leaves `doctitle` to default from the
        // `title` attribute. The document still has no title. Each
        // expectation is Asciidoctor's.
        let doc = Parser::default().parse(":title: Ti\n\nx{doctitle}x");

        assert_eq!(rendered_paragraphs(&doc), ["xTix"]);
        assert_eq!(
            doc.attribute_value("doctitle"),
            InterpretedValue::Value("Ti")
        );
        assert_eq!(doc.header().title(), None);
        assert_eq!(doc.doctitle(), Some("Ti"));

        for (source, expected) in [
            // The value is the attribute's, which has been through the header
            // substitutions and no others.
            (":title: *Ti* & {empty}x\n\nx{doctitle}x", "x*Ti* &amp; xx"),
            (":title: {x}\n:x: Y\n\nx{doctitle}x", "x{x}x"),
            (":x: Y\n:title: {x}\n\nx{doctitle}x", "xYx"),
            // An entry with no value sets `title`, and so `doctitle`, to an
            // empty value.
            (":title:\n\nx{doctitle}x", "xx"),
            // The entry's name is matched as it is stored.
            (":Title: Ti\n\nx{doctitle}x", "xTix"),
            // The `title` attribute itself is gone by the time the body is
            // converted.
            (":title: Ti\n\nx{doctitle}x {title}", "xTix {title}"),
            // The rest of the header is read as usual.
            (
                "// comment\n:title: Ti\n:author: A B\n\nx{doctitle}x {author}",
                "xTix A B",
            ),
        ] {
            assert_eq!(last_paragraph(source), expected, "source: {source:?}");
        }
    }

    #[test]
    fn doctitle_defaults_to_the_title_attribute_only_when_the_header_leaves_it_unset() {
        // Each expectation is Asciidoctor's.
        for (source, expected) in [
            // An entry that unsets `doctitle` leaves it to default.
            (":title: Ti\n:!doctitle:\n\nx{doctitle}x", "xTix"),
            (
                ":title: Ti\n:doctitle: D\n:!doctitle:\n\nx{doctitle}x",
                "xTix",
            ),
            // An entry that sets it, to a value or to none, does not.
            (":title: Ti\n:doctitle:\n\nx{doctitle}x", "xx"),
            (":title: Ti\n:doctitle: D\n\nx{doctitle}x", "xDx"),
            (":doctitle: D\n:title: Ti\n\nx{doctitle}x", "xDx"),
            // There is nothing to default from once `title` is unset.
            (":title: Ti\n:!title:\n\nx{doctitle}x", "x{doctitle}x"),
            ("x{doctitle}x", "x{doctitle}x"),
            // A title line sets `doctitle` itself.
            (":title: Ti\n= T\n\nx{doctitle}x", "xTx"),
            ("= T\n:title: Ti\n\nx{doctitle}x", "xTx"),
        ] {
            assert_eq!(last_paragraph(source), expected, "source: {source:?}");
        }
    }

    #[test]
    fn doctitle_defaults_to_the_title_attribute_at_the_end_of_the_header() {
        // Each expectation is Asciidoctor's.
        for (source, expected) in [
            // The default is not yet in place for the header's own entries.
            (":title: Ti\n:seen: a{doctitle}b\n\n{seen}", "a{doctitle}b"),
            // An entry in the body changes `title` or `doctitle` from then
            // on, and the default is not worked out again.
            (
                ":title: Ti\n\npara\n\n:title: Later\n\nx{doctitle}x",
                "xTix",
            ),
            (
                ":title: Ti\n\npara\n\n:!doctitle:\n\nx{doctitle}x",
                "x{doctitle}x",
            ),
            (":title: Ti\n\npara\n\n:doctitle: B\n\nx{doctitle}x", "xBx"),
            // The attribute is not the document's title in the body, so a
            // reference to the document has none to show.
            (":title: Ti\n\n<<#>>", r##"<a href="#">[^top]</a>"##),
        ] {
            assert_eq!(last_paragraph(source), expected, "source: {source:?}");
        }
    }

    #[test]
    fn doctitle_defaults_to_the_title_attribute_under_an_api_lock() {
        // Asciidoctor: `attributes: { 'doctitle' => nil }`. The default is
        // assigned to the locked attribute, as a title line's value is, and
        // the lock stays: no entry changes the attribute, in the header or
        // below it.
        for (source, expected) in [
            (":title: Ti\n\nx{doctitle}x", "xTix"),
            (":title: Ti\n:doctitle: B\n\nx{doctitle}x", "xTix"),
            (":title: Ti\n\npara\n\n:doctitle: B\n\nx{doctitle}x", "xTix"),
        ] {
            let mut parser = parser_with_locked_doctitle(None);
            let doc = parser.parse(source);

            assert_eq!(
                rendered_paragraphs(&doc).pop().unwrap(),
                expected,
                "source: {source:?}"
            );
        }

        // Asciidoctor: `attributes: { 'doctitle' => '' }` and
        // `{ 'doctitle' => 'API' }`. An attribute that the API sets is not
        // left to default.
        for (value, expected) in [("", "xx"), ("API", "xAPIx")] {
            let mut parser = parser_with_locked_doctitle(Some(value));
            let doc = parser.parse(":title: Ti\n\nx{doctitle}x");

            assert_eq!(rendered_paragraphs(&doc), [expected], "value: {value:?}");
        }
    }

    #[test]
    fn doctitle_defaults_to_a_title_attribute_from_the_api() {
        // Asciidoctor: `attributes: { 'title' => 'AT' }`, which no entry can
        // change, and `{ 'title' => 'AT@' }`, which one can.
        for (context, source, expected) in [
            (ModificationContext::ApiOnly, "x{doctitle}x", "xATx"),
            (
                ModificationContext::ApiOnly,
                ":!title:\n\nx{doctitle}x",
                "xATx",
            ),
            (ModificationContext::Anywhere, "x{doctitle}x", "xATx"),
            (
                ModificationContext::Anywhere,
                ":!title:\n\nx{doctitle}x",
                "x{doctitle}x",
            ),
            (
                ModificationContext::Anywhere,
                ":title: Ti\n\nx{doctitle}x",
                "xTix",
            ),
            // A title line sets `doctitle` itself.
            (
                ModificationContext::ApiOnly,
                "= T\n\nx{doctitle}x {title}",
                "xTx {title}",
            ),
        ] {
            let mut parser = Parser::default().with_intrinsic_attribute("title", "AT", context);
            let doc = parser.parse(source);

            assert_eq!(
                rendered_paragraphs(&doc),
                [expected],
                "context: {context:?}, source: {source:?}"
            );
        }
    }

    #[test]
    fn reference_to_the_document_names_its_title_not_the_doctitle_attribute() {
        // A cross reference to the document as a whole shows the document's
        // title. An entry in the body changes the `doctitle` attribute, and
        // not the title. Each expectation is Asciidoctor's.
        assert_eq!(
            last_paragraph("= T\n\n:doctitle: Body\n\n<<#>>"),
            r##"<a href="#">T</a>"##
        );
        assert_eq!(
            last_paragraph("= T\n\n:!doctitle:\n\n<<#>>"),
            r##"<a href="#">T</a>"##
        );

        // The attribute itself does change.
        assert_eq!(
            last_paragraph("= T\n\n:doctitle: Body\n\n<<#>> {doctitle}"),
            r##"<a href="#">T</a> Body"##
        );

        // A title that an attribute reference completes is fixed at the end
        // of the header as well.
        assert_eq!(
            last_paragraph("= T {x}\n:x: Y\n\n:x: Z\n\n<<#>>"),
            r##"<a href="#">T Y</a>"##
        );

        // So is a title that the `doctitle` attribute supplied. Without a
        // title line the header runs up to the first block, so the second
        // entry here is part of it and the third is not.
        assert_eq!(
            last_paragraph(":doctitle: D\n\n:doctitle: Body\n\npara\n\n:doctitle: Body2\n\n<<#>>"),
            r##"<a href="#">Body</a>"##
        );

        // A `doctitle` that only the body sets is no title at all.
        assert_eq!(
            last_paragraph("para\n\n:doctitle: Body\n\n<<#>>"),
            r##"<a href="#">[^top]</a>"##
        );
    }

    #[test]
    fn reference_to_the_document_in_a_section_title_names_its_title() {
        // The reference is part of the section's title, so of its ID and of
        // the text of a reference to the section. Each expectation is
        // Asciidoctor's.
        assert_eq!(
            last_paragraph("= T\n\n:doctitle: Body\n\n== S <<#>>\n\ntext <<_s_t>>"),
            r##"text <a href="#_s_t">S T</a>"##
        );
        assert_eq!(
            last_paragraph("= *T* x\n\n== S <<#>>\n\n<<_s_t_x>>"),
            r##"<a href="#_s_t_x">S <strong>T</strong> x</a>"##
        );
    }

    #[test]
    fn reference_to_the_document_by_its_id_names_its_title() {
        // A reference by the document's ID shows the title too: not the
        // `title` attribute, which overrides the title only in
        // `Document::doctitle`, and not the `doctitle` attribute. Each
        // expectation is Asciidoctor's.
        let doc = Parser::default().parse("[#did]\n= T\n:title: Ti\n\n<<did>>");
        assert_eq!(doc.doctitle(), Some("Ti"));
        assert_eq!(
            doc.child_blocks().last().unwrap().rendered_content(),
            Some(r##"<a href="#did">T</a>"##)
        );

        assert_eq!(
            last_paragraph("[#did]\n= T\n\n:doctitle: Body\n\n<<did>>"),
            r##"<a href="#did">T</a>"##
        );
    }

    #[test]
    fn reference_to_the_document_keeps_the_markup_of_its_title() {
        // The title is shown as it is converted, as a section's title is in a
        // reference to the section. Each expectation is Asciidoctor's.
        assert_eq!(
            last_paragraph("= *T*\n\n<<#>>"),
            r##"<a href="#"><strong>T</strong></a>"##
        );
        assert_eq!(
            last_paragraph("= T `code` _em_ & <x>\n\n<<#>>"),
            r##"<a href="#">T <code>code</code> <em>em</em> &amp; &lt;x&gt;</a>"##
        );
        assert_eq!(
            last_paragraph("= T image:a.png[] x\n\n<<#>>"),
            r##"<a href="#">T <span class="image"><img src="a.png" alt="a"></span> x</a>"##
        );
        assert_eq!(
            last_paragraph("= T icon:heart[] x\n\n<<#>>"),
            r##"<a href="#">T <span class="icon">[heart&#93;</span> x</a>"##
        );

        // Spaces are kept as they are, too.
        assert_eq!(
            last_paragraph("= T  *a*   b\n\n<<#>>"),
            r##"<a href="#">T  <strong>a</strong>   b</a>"##
        );
    }

    #[test]
    fn reference_to_the_document_names_a_title_from_the_doctitle_attribute() {
        // A title that the `doctitle` attribute supplies is converted like
        // any other, and that is what the reference shows. Each expectation
        // is Asciidoctor's.
        for source in [
            ":doctitle: *Other*\n= T\n\n<<#>>",
            ":doctitle: *Other*\n\n<<#>>",
            "= T\n:doctitle: *Other*\n\n<<#>>",
        ] {
            assert_eq!(
                last_paragraph(source),
                r##"<a href="#"><strong>Other</strong></a>"##,
                "source: {source:?}"
            );
        }

        assert_eq!(
            last_paragraph("[#did]\n= T\n:doctitle: *Other*\n\n<<did>>"),
            r##"<a href="#did"><strong>Other</strong></a>"##
        );
        assert_eq!(
            last_paragraph("= T\n:doctitle: {x} D\n:x: Y\n\n<<#>>"),
            r##"<a href="#">Y D</a>"##
        );
    }

    #[test]
    fn reference_to_the_document_drops_the_anchors_of_its_title() {
        // An anchor in the title would be nested in the reference's own, so
        // its tags are dropped and its text kept. Each expectation is
        // Asciidoctor's.
        assert_eq!(
            last_paragraph("= T https://example.org[link] x\n\n<<#>>"),
            r##"<a href="#">T link x</a>"##
        );
        assert_eq!(
            last_paragraph("= T https://example.org x\n\n<<#>>"),
            r##"<a href="#">T https://example.org x</a>"##
        );
        assert_eq!(
            last_paragraph("= T [[a1]]anch\n\n<<#>>"),
            r##"<a href="#">T anch</a>"##
        );

        // That goes for the anchor of a footnote's mark, and only for it.
        assert_eq!(
            last_paragraph("= T footnote:[note]\n\n<<#>>"),
            r##"<a href="#">T <sup class="footnote">[1]</sup></a>"##
        );
    }

    #[test]
    fn anchor_at_the_end_of_the_title_is_the_document_id() {
        // A trailing anchor is removed from the title and becomes the
        // document ID, as it does for a section title (#1672, item 6).
        let doc = Parser::default().parse("= Title [[tid]]\n\n<<tid>> / {doctitle}");

        assert_eq!(doc.header().title(), Some("Title"));
        assert_eq!(doc.header().id(), Some("tid"));
        assert_eq!(
            doc.child_blocks().last().unwrap().rendered_content(),
            Some("<a href=\"#tid\">Title</a> / Title")
        );

        // An ID from a block attribute line above the title wins, but the
        // anchor is still removed from the title.
        let doc = Parser::default().parse("[#other]\n= Title [[tid,Ref]]\n\nbody");

        assert_eq!(doc.header().title(), Some("Title"));
        assert_eq!(doc.header().id(), Some("other"));

        // An anchor earlier in the title that names the same ID registers
        // nothing ahead of it, so a reference to the ID shows the title, as
        // in Asciidoctor.
        let doc = Parser::default().parse("= [[a]]T [[a]]\n\n<<a>>");

        assert_eq!(doc.header().title(), Some(r#"<a id="a"></a>T"#));
        assert_eq!(doc.header().id(), Some("a"));
        assert_eq!(rendered_paragraphs(&doc), [r##"<a href="#a">T</a>"##]);
        assert!(doc.warnings().next().is_none());
    }

    #[test]
    fn author_attribute_with_four_or_more_parts_is_partitioned() {
        // A value with more than three parts does not match the author pattern,
        // so it is partitioned by splitting on whitespace into at most three
        // parts. The trailing parts are assigned to `lastname` and repeated
        // interior whitespace is condensed.
        let mut parser = Parser::default();
        let _doc = parser.parse(":author: Leroy  Harold  Scherer,  Jr.");

        assert_eq!(
            parser.attribute_value("author"),
            InterpretedValue::Value("Leroy Harold Scherer, Jr.")
        );
        assert_eq!(
            parser.attribute_value("firstname"),
            InterpretedValue::Value("Leroy")
        );
        assert_eq!(
            parser.attribute_value("middlename"),
            InterpretedValue::Value("Harold")
        );
        assert_eq!(
            parser.attribute_value("lastname"),
            InterpretedValue::Value("Scherer, Jr.")
        );
        assert_eq!(
            parser.attribute_value("authorinitials"),
            InterpretedValue::Value("LHS")
        );
    }

    #[test]
    fn author_attribute_two_part_fallback_partitions_lastname() {
        // A two-part value that does not match the author pattern (here because
        // of the comma attached to the first part) still partitions into a
        // first and last name via the whitespace split.
        let mut parser = Parser::default();
        let _doc = parser.parse(":author: Jane, Doe");

        assert_eq!(
            parser.attribute_value("author"),
            InterpretedValue::Value("Jane, Doe")
        );
        assert_eq!(
            parser.attribute_value("firstname"),
            InterpretedValue::Value("Jane,")
        );
        assert_eq!(
            parser.attribute_value("middlename"),
            InterpretedValue::Unset
        );
        assert_eq!(
            parser.attribute_value("lastname"),
            InterpretedValue::Value("Doe")
        );
    }

    #[test]
    fn author_attribute_single_part_fallback_is_firstname_only() {
        // A single-token value that does not match the author pattern
        // partitions to `firstname` alone, with no middle or last name.
        let mut parser = Parser::default();
        let _doc = parser.parse(":author: Jane,");

        assert_eq!(
            parser.attribute_value("author"),
            InterpretedValue::Value("Jane,")
        );
        assert_eq!(
            parser.attribute_value("firstname"),
            InterpretedValue::Value("Jane,")
        );
        assert_eq!(
            parser.attribute_value("middlename"),
            InterpretedValue::Unset
        );
        assert_eq!(parser.attribute_value("lastname"), InterpretedValue::Unset);
    }

    #[test]
    fn author_attribute_four_or_more_parts_with_inline_email() {
        // A four-plus-part fallback value that carries a trailing `<email>`
        // must split the email off before partitioning, so it lands in
        // `email` rather than being absorbed into `lastname`.
        let mut parser = Parser::default();
        let _doc = parser.parse(":author: Leroy  Harold  Scherer,  Jr. <leroy@example.com>");

        assert_eq!(
            parser.attribute_value("firstname"),
            InterpretedValue::Value("Leroy")
        );
        assert_eq!(
            parser.attribute_value("middlename"),
            InterpretedValue::Value("Harold")
        );
        assert_eq!(
            parser.attribute_value("lastname"),
            InterpretedValue::Value("Scherer, Jr.")
        );
        assert_eq!(
            parser.attribute_value("email"),
            InterpretedValue::Value("leroy@example.com")
        );
        assert_eq!(
            parser.attribute_value("authorinitials"),
            InterpretedValue::Value("LHS")
        );
    }

    #[test]
    fn author_attribute_reference_expands_and_partitions() {
        // A `:author:` value given entirely as an attribute reference is
        // expanded and then partitioned by the names-only rules, so it
        // yields the same metadata as the equivalent literal
        // four-plus-part name.
        let mut parser = Parser::default();
        let _doc = parser.parse(":full-name: Leroy Harold Scherer, Jr.\n:author: {full-name}");

        assert_eq!(
            parser.attribute_value("firstname"),
            InterpretedValue::Value("Leroy")
        );
        assert_eq!(
            parser.attribute_value("middlename"),
            InterpretedValue::Value("Harold")
        );
        assert_eq!(
            parser.attribute_value("lastname"),
            InterpretedValue::Value("Scherer, Jr.")
        );
        assert_eq!(
            parser.attribute_value("authorinitials"),
            InterpretedValue::Value("LHS")
        );
    }

    #[test]
    fn author_attribute_reference_within_larger_value_expands_and_partitions() {
        // The same partitioning applies when the reference is only part of the
        // value (so the single-attribute fast path is not taken) and the
        // expanded result still fails the author pattern.
        let mut parser = Parser::default();
        let _doc = parser.parse(":rest: Harold Scherer, Jr.\n:author: Leroy {rest}");

        assert_eq!(
            parser.attribute_value("firstname"),
            InterpretedValue::Value("Leroy")
        );
        assert_eq!(
            parser.attribute_value("middlename"),
            InterpretedValue::Value("Harold")
        );
        assert_eq!(
            parser.attribute_value("lastname"),
            InterpretedValue::Value("Scherer, Jr.")
        );
    }

    #[test]
    fn author_attribute_non_breaking_space_is_not_a_name_separator() {
        // Only ASCII whitespace separates name parts. A non-breaking space
        // (U+00A0) joining two words keeps them as a single first name,
        // matching Ruby's whitespace split.
        let mut parser = Parser::default();
        let _doc = parser.parse(":author: John\u{a0}Doe Scherer, Jr.");

        assert_eq!(
            parser.attribute_value("firstname"),
            InterpretedValue::Value("John\u{a0}Doe")
        );
        assert_eq!(
            parser.attribute_value("middlename"),
            InterpretedValue::Value("Scherer,")
        );
        assert_eq!(
            parser.attribute_value("lastname"),
            InterpretedValue::Value("Jr.")
        );
    }

    #[test]
    fn sets_author_attributes_from_author_attribute_two_names() {
        let mut parser = Parser::default();
        let _doc = parser.parse(":author: Jane Doe");

        // Verify that individual author attributes are set.
        assert_eq!(
            parser.attribute_value("firstname"),
            InterpretedValue::Value("Jane")
        );
        assert_eq!(
            parser.attribute_value("middlename"),
            InterpretedValue::Unset
        );
        assert_eq!(
            parser.attribute_value("lastname"),
            InterpretedValue::Value("Doe")
        );
        assert_eq!(
            parser.attribute_value("authorinitials"),
            InterpretedValue::Value("JD")
        );
        assert_eq!(parser.attribute_value("email"), InterpretedValue::Unset);
    }

    #[test]
    fn sets_author_attributes_from_author_attribute_single_name() {
        let mut parser = Parser::default();
        let _doc = parser.parse(":author: Cher");

        // Verify that individual author attributes are set.
        assert_eq!(
            parser.attribute_value("firstname"),
            InterpretedValue::Value("Cher")
        );
        assert_eq!(
            parser.attribute_value("middlename"),
            InterpretedValue::Unset
        );
        assert_eq!(parser.attribute_value("lastname"), InterpretedValue::Unset);
        assert_eq!(
            parser.attribute_value("authorinitials"),
            InterpretedValue::Value("C")
        );
        assert_eq!(parser.attribute_value("email"), InterpretedValue::Unset);
    }

    #[test]
    fn sets_author_attributes_from_empty_string() {
        let mut parser = Parser::default();
        let _doc = parser.parse(":author:");

        // Verify that individual author attributes are set.
        assert_eq!(parser.attribute_value("firstname"), InterpretedValue::Unset);
        assert_eq!(
            parser.attribute_value("middlename"),
            InterpretedValue::Unset
        );
        assert_eq!(parser.attribute_value("lastname"), InterpretedValue::Unset);
        assert_eq!(
            parser.attribute_value("authorinitials"),
            InterpretedValue::Unset
        );
        assert_eq!(parser.attribute_value("email"), InterpretedValue::Unset);

        assert_eq!(parser.attribute_value("author"), InterpretedValue::Set);
    }

    #[test]
    fn authors_from_author_line() {
        let doc = Parser::default().parse("= Title\nKismet R. Lee <kismet@asciidoctor.org>");

        assert_eq!(doc.authors().len(), 1);

        let author = doc.authors().first().unwrap();
        assert_eq!(author.name(), "Kismet R. Lee");
        assert_eq!(author.email(), Some("kismet@asciidoctor.org"));
        assert_eq!(author.initials(), "KRL");
    }

    #[test]
    fn authors_from_author_attribute() {
        // With no author line, a directly-assigned `author` attribute stands in
        // for a single author, taking its email from the `email` attribute.
        let doc =
            Parser::default().parse("= Title\n:author: Jane Q. Public\n:email: jane@example.com");

        assert_eq!(doc.authors().len(), 1);

        let author = doc.authors().first().unwrap();
        assert_eq!(author.name(), "Jane Q. Public");
        assert_eq!(author.firstname(), "Jane");
        assert_eq!(author.middlename(), Some("Q."));
        assert_eq!(author.lastname(), Some("Public"));
        assert_eq!(author.email(), Some("jane@example.com"));
        assert_eq!(author.initials(), "JQP");
    }

    #[test]
    fn authors_from_author_attribute_with_inline_email() {
        // The email may be given inline in the `author` attribute value; the
        // resolved author reflects the parsed name and that email.
        let doc = Parser::default().parse("= Title\n:author: John Q. Smith <john@example.com>");

        assert_eq!(doc.authors().len(), 1);

        let author = doc.authors().first().unwrap();
        assert_eq!(author.name(), "John Q. Smith");
        assert_eq!(author.firstname(), "John");
        assert_eq!(author.middlename(), Some("Q."));
        assert_eq!(author.lastname(), Some("Smith"));
        assert_eq!(author.email(), Some("john@example.com"));
        assert_eq!(author.initials(), "JQS");
    }

    #[test]
    fn authors_is_empty_without_author_info() {
        let doc = Parser::default().parse("= Title\n\nBody.");

        assert!(doc.authors().is_empty());
    }

    #[test]
    fn authorcount_reflects_author_line() {
        // The `authorcount` attribute counts the resolved authors, whether they
        // come from the author line …
        let doc = Parser::default().parse("= Title\nJane Doe; John Smith\n\nBody.");

        assert_eq!(doc.authors().len(), 2);
        assert_eq!(
            doc.attribute_value("authorcount"),
            InterpretedValue::Value("2")
        );

        // … or from a single `:author:` attribute entry.
        let doc = Parser::default().parse(":author: Jane Doe\n\nBody.");

        assert_eq!(
            doc.attribute_value("authorcount"),
            InterpretedValue::Value("1")
        );

        // A document with no author information reports a count of zero.
        let doc = Parser::default().parse("= Title\n\nBody.");

        assert_eq!(
            doc.attribute_value("authorcount"),
            InterpretedValue::Value("0")
        );
    }

    /// Asserts, for each `(source, expected)` pair, that the last block of
    /// `source` reads `expected`.
    fn assert_body_texts(cases: &[(&str, &str)]) {
        for (source, expected) in cases {
            assert_eq!(body_text(source), *expected, "source: {source:?}");
        }
    }

    #[test]
    fn authorcount_is_assigned_by_the_author_line_as_it_is_read() {
        // Nothing assigns `authorcount` before the author line does, so a
        // reference above the line is unresolved, while one below it sees the
        // line's count, and so does the title, whose remaining references
        // resolve at the end of the header. Each expectation is Asciidoctor's.
        let doc = Parser::default()
            .parse("= T\nJane Q Doe; Ann Lee\n:doctitle: {authorcount} authors: {authors}");

        assert_eq!(
            doc.attribute_value("doctitle"),
            InterpretedValue::Value("2 authors: Jane Q Doe, Ann Lee")
        );
        assert_eq!(doc.header().title(), Some("2 authors: Jane Q Doe, Ann Lee"));

        let doc =
            Parser::default().parse("= {authorcount} authors: {author_2}\nJane Q Doe; Ann Lee");

        assert_eq!(
            doc.attribute_value("doctitle"),
            InterpretedValue::Value("{authorcount} authors: {author_2}")
        );
        assert_eq!(doc.header().title(), Some("2 authors: Ann Lee"));

        let doc = Parser::default().parse("= {authorcount} by {author}\nJane Doe");
        assert_eq!(doc.header().title(), Some("1 by Jane Doe"));

        assert_body_texts(&[
            (
                "= T\n:x: {authorcount}\nJane Doe\n:y: {authorcount}\n\nx={x} y={y} count={authorcount}",
                "x={authorcount} y=1 count=1",
            ),
            (
                "= T\nJane Doe; Ann Lee\n:x: {authorcount}\n\nx={x} count={authorcount}",
                "x=2 count=2",
            ),
            // The revision line sees the count, and so do the author line's
            // own values, which are substituted once the line is counted.
            (
                "= T\nJane Doe\nv1.0, 2020-01-01: rev {authorcount}\n\n{revremark}",
                "rev 1",
            ),
            ("= T\nJane {authorcount}\n\n{author}", "Jane 1"),
            // An entry below the line that replaces its authors changes the
            // count only once the header has been read.
            (
                "= T\nJane Doe; Ann Lee\n:author: Bob Smith\n:x: {authorcount}\n\nx={x} count={authorcount}",
                "x=2 count=1",
            ),
            (
                "= T\nJane Doe\n:authors: Bob Smith; Al Ray; Cy Dee\n:x: {authorcount}\n\nx={x} count={authorcount}",
                "x=1 count=3",
            ),
            (
                "= T\nJane Doe; Ann Lee\n:author_2: Bob Smith\n:x: {authorcount}\n\nx={x} count={authorcount}",
                "x=2 count=2",
            ),
        ]);
    }

    #[test]
    fn authorcount_without_an_author_line_is_assigned_at_the_end_of_the_header() {
        // Without an author line the count, `0` included, is assigned once the
        // header has been read, so no header entry sees it, while the title
        // that the `doctitle` entry supplies resolves its references after the
        // count is in place. Each expectation is Asciidoctor's.
        let doc = Parser::default().parse(
            ":authors: Jane Q Doe; Ann Lee\n:doctitle: {authorcount} by {author_2} and {firstname}",
        );

        assert_eq!(
            doc.attribute_value("doctitle"),
            InterpretedValue::Value("{authorcount} by {author_2} and {firstname}")
        );
        assert_eq!(doc.header().title(), Some("2 by Ann Lee and Jane"));
        assert_eq!(
            doc.attribute_value("authorcount"),
            InterpretedValue::Value("2")
        );

        assert_body_texts(&[
            (
                ":x: {authorcount}\n\nx={x} count={authorcount}",
                "x={authorcount} count=0",
            ),
            (
                "= T\n:x: {authorcount}\n\nx={x} count={authorcount}",
                "x={authorcount} count=0",
            ),
            (
                "= T\n:author: Jane Doe\n:x: {authorcount}\n\nx={x} count={authorcount}",
                "x={authorcount} count=1",
            ),
            (
                ":author: Jane Doe\n:x: {authorcount}\n\nx={x} count={authorcount}",
                "x={authorcount} count=1",
            ),
            (
                "= T\n:authors: Jane Doe; Ann Lee\n:x: {authorcount}\n\nx={x} count={authorcount}",
                "x={authorcount} count=2",
            ),
            (
                ":authors: Jane Doe; Ann Lee\n:x: {authorcount}\n\nx={x} count={authorcount}",
                "x={authorcount} count=2",
            ),
            // The body of a document with no author sees `0`, header or not.
            ("Body: {authorcount}", "Body: 0"),
            ("= T\n\nBody: {authorcount}", "Body: 0"),
        ]);

        // So does one whose title a block title above it demotes.
        let doc = Parser::default().parse(".Block title\n= T\n\ncount={authorcount}");
        assert_rendered_contains(&doc, "count=0");
    }

    #[test]
    fn authorcount_entry_gives_way_to_the_header() {
        // The header assigns the count wherever an author line's count does
        // not stand, replacing what an entry gave it. Below an author line
        // whose authors stand, an entry has the last word. Each expectation
        // is Asciidoctor's.
        assert_body_texts(&[
            (
                "= T\n:authorcount: 5\n:x: {authorcount}\n\nx={x} count={authorcount}",
                "x=5 count=0",
            ),
            (
                ":authorcount: 5\n:x: {authorcount}\n\nx={x} count={authorcount}",
                "x=5 count=0",
            ),
            ("= T\n:authorcount!:\n\ncount={authorcount}", "count=0"),
            (
                "= T\n:author: Jane Doe\n:authorcount: 5\n\ncount={authorcount}",
                "count=1",
            ),
            (
                ":author: Jane Doe\n:authorcount: 5\n\ncount={authorcount}",
                "count=1",
            ),
            // The author line replaces what an entry above it assigned …
            (
                "= T\n:authorcount: 5\nJane Doe\n:x: {authorcount}\n\nx={x} count={authorcount}",
                "x=1 count=1",
            ),
            // … while an entry below it stands, unless another entry below it
            // replaces the line's authors.
            (
                "= T\nJane Doe\n:authorcount: 5\n:x: {authorcount}\n\nx={x} count={authorcount}",
                "x=5 count=5",
            ),
            (
                "= T\nJane Doe; Ann Lee\n:authorcount: 5\n\ncount={authorcount}",
                "count=5",
            ),
            (
                "= T\nJane Doe\n:authorcount!:\n\ncount={authorcount}",
                "count={authorcount}",
            ),
            (
                "= T\nJane Doe; Ann Lee\n:authorcount: 5\n:author_2: Bob Smith\n\ncount={authorcount}",
                "count=2",
            ),
            // An entry in the body is not overridden.
            ("= T\n\n:authorcount: 5\n\ncount={authorcount}", "count=5"),
        ]);
    }

    #[test]
    fn authorcount_set_through_the_api_is_assigned_by_the_header() {
        // Asciidoctor assigns the count past the lock on a value the API set,
        // which still keeps the body from changing it. Each expectation is
        // Asciidoctor's, with `authorcount` set hard (`9`) or soft (`9@`).
        let body = |ctx, source: &str| {
            let doc = Parser::default()
                .with_intrinsic_attribute("authorcount", "9", ctx)
                .parse(source);

            doc.child_blocks()
                .last()
                .and_then(|b| b.rendered_content())
                .unwrap_or_default()
                .to_string()
        };

        for ctx in [ModificationContext::ApiOnly, ModificationContext::Anywhere] {
            assert_eq!(
                body(ctx, "= T\n:x: {authorcount}\n\n{x} {authorcount}"),
                "9 0"
            );
            assert_eq!(body(ctx, "= T\nJane Doe\n\n{authorcount}"), "1");
        }

        let source = "= T\n\n:authorcount: 3\n\n{authorcount}";
        assert_eq!(body(ModificationContext::ApiOnly, source), "0");
        assert_eq!(body(ModificationContext::Anywhere, source), "3");
    }

    #[test]
    fn authorcount_in_the_header_of_an_asciidoc_cell() {
        // A cell's author line assigns the cell's count past the lock on the
        // count the cell inherited, as Asciidoctor does. At the end of the
        // cell's header, the authors the cell inherited replace the line's, as
        // entries below it would. Each expectation is Asciidoctor's.
        let doc = Parser::default().parse(
            "= Doc\nJane Doe; Ann Lee\n\n|===\na|\n= Cell\n:x: {authorcount}\nBob Smith\n:y: {authorcount}\n\nx={x} y={y} count={authorcount}\n|===\n\nafter={authorcount}",
        );
        assert_rendered_contains(&doc, "x=2 y=1 count=2");
        assert_rendered_contains(&doc, "after=2");

        let doc = Parser::default().parse(
            "= Doc\n\n|===\na|\n= Cell\n:x: {authorcount}\nBob Smith; Al Ray; Cy Dee\n:y: {authorcount}\n\nx={x} y={y} count={authorcount}\n|===",
        );
        assert_rendered_contains(&doc, "x=0 y=3 count=3");

        // An entry in the cell cannot change the count, which it inherited.
        let doc = Parser::default().parse(
            "= Doc\nJane Doe; Ann Lee\n\n|===\na|\n= Cell\nBob Smith\n:authorcount: 7\n\ncount={authorcount}\n|===",
        );
        assert_rendered_contains(&doc, "count=2");

        // A count that the enclosing document unset is not inherited.
        let doc = Parser::default().parse(
            "= Doc\nJane Doe\n:authorcount!:\n\n|===\na|\n= Cell\n:x: {authorcount}\n\nx={x} count={authorcount}\n|===",
        );
        assert_rendered_contains(&doc, "x={authorcount} count=1");

        // A cell without a header keeps the count it inherited.
        let doc = Parser::default().parse("= T\nJane Doe\n\n|===\na|\ncount={authorcount}\n|===");
        assert_rendered_contains(&doc, "count=1");
    }

    #[test]
    fn authorcount_is_defined_for_preprocessor_conditionals() {
        // Conditionals are evaluated in the preprocessing pass, before the
        // header is parsed, and they still find the count where the header
        // assigns it: in the body, and below the author line. Each expectation
        // is Asciidoctor's. (The pass's own tests, in `parser::preprocessor`,
        // cover the rest of the header-derived attributes.)
        assert_body_texts(&[
            (
                "= T\n\nifdef::authorcount[Count is available]",
                "Count is available",
            ),
            (
                "Body\n\nifdef::authorcount[Count is available]",
                "Count is available",
            ),
            (
                "= T\n\nifeval::[{authorcount} == 0]\nzero\nendif::[]",
                "zero",
            ),
            ("= T\n\nifndef::authorcount[]\nnone\nendif::[]", ""),
            (
                "= T\nJane Doe; Ann Lee\n\nifdef::authorcount[count={authorcount}]",
                "count=2",
            ),
            (
                "= T\nJane Doe\nifdef::authorcount[:x: yes]\n\nx={x}",
                "x=yes",
            ),
        ]);

        let doc = Parser::default()
            .parse("= T\nJane Doe\n\n|===\na|\nifdef::authorcount[cell count={authorcount}]\n|===");
        assert_rendered_contains(&doc, "cell count=1");
    }

    #[test]
    fn explicit_authorinitials_after_author_still_wins() {
        // An explicit `:authorinitials:` entry is honored regardless of whether
        // it precedes or follows the `:author:` entry.
        let doc = Parser::default().parse(":author: Doc Writer\n:authorinitials: DOC\n\nBody.");

        assert_eq!(
            doc.attribute_value("authorinitials"),
            InterpretedValue::Value("DOC")
        );

        // A second `:author:` entry after the explicit initials does not
        // clobber them.
        let doc = Parser::default()
            .parse(":author: Jane Roe\n:authorinitials: DOC\n:author: Doc Writer\n\nBody.");

        assert_eq!(
            doc.attribute_value("author"),
            InterpretedValue::Value("Doc Writer")
        );
        assert_eq!(
            doc.attribute_value("authorinitials"),
            InterpretedValue::Value("DOC")
        );
    }

    #[test]
    fn later_author_entry_redrives_initials_without_explicit_override() {
        // Without an explicit `:authorinitials:` entry, a later `:author:`
        // overwrites the initials derived from the earlier one.
        let doc = Parser::default().parse(":author: Jane Roe\n:author: Doc Writer\n\nBody.");

        assert_eq!(
            doc.attribute_value("authorinitials"),
            InterpretedValue::Value("DW")
        );
    }

    #[test]
    fn single_author_entry_sets_combined_authors_attribute() {
        // A single `:author:` entry sets the combined `authors` attribute to
        // the author's name, matching Asciidoctor (`{authors}` equals
        // `{author}`), just as the implicit author line already does.
        let doc = Parser::default().parse(":author: Doc Writer\n\nBody.");

        assert_eq!(
            doc.attribute_value("author"),
            InterpretedValue::Value("Doc Writer")
        );
        assert_eq!(
            doc.attribute_value("authors"),
            InterpretedValue::Value("Doc Writer")
        );

        // The name is reconstructed the same way in the `authors` string, and
        // an explicit `:authorinitials:` override is still preserved
        // (the reason this path populates `authors` inline rather than
        // via the shared metadata routine).
        let doc = Parser::default()
            .parse("= T\n:authorinitials: DOC\n:author: Kismet R. Chameleon\n\nBody.");

        assert_eq!(
            doc.attribute_value("author"),
            InterpretedValue::Value("Kismet R. Chameleon")
        );
        assert_eq!(
            doc.attribute_value("authors"),
            InterpretedValue::Value("Kismet R. Chameleon")
        );
        assert_eq!(
            doc.attribute_value("authorinitials"),
            InterpretedValue::Value("DOC")
        );
    }

    #[test]
    fn author_entry_set_to_nothing_outranks_authors_and_indexed_authors() {
        // An `:author:` entry with no value still sets `author`, so, as in
        // Asciidoctor, it is the entry that says who the author is: nobody.
        // Neither `authors` nor `author_1` is consulted in its place,
        // whichever order the entries come in. Each report below is the
        // output of Asciidoctor 2.0.26.
        let report = "{author} / {firstname} / {middlename} / {lastname} / {authorinitials} / \
                      {authors} / {authorcount}";

        for header in [
            "= T\n:author:\n:authors: Al Bo; Cy Di",
            "= T\n:authors: Al Bo; Cy Di\n:author:",
            ":author:\n:authors: Al Bo; Cy Di",
        ] {
            assert_eq!(
                body_text(&format!("{header}\n\n{report}")),
                " / {firstname} / {middlename} / {lastname} / {authorinitials} / Al Bo; Cy Di / 0",
                "header: {header:?}"
            );
        }

        assert_eq!(
            body_text(&format!("= T\n:author:\n:author_1: Al Bo\n\n{report}")),
            " / {firstname} / {middlename} / {lastname} / {authorinitials} / {authors} / 0"
        );

        // The document then has no authors.
        let doc = Parser::default().parse("= T\n:author:\n:authors: Al Bo; Cy Di");
        assert!(doc.header().authors().is_empty());

        // An `author` that the API sets to nothing does the same.
        let doc = Parser::default()
            .with_intrinsic_attribute("author", "", ModificationContext::ApiOnly)
            .parse(&format!("= T\n:authors: Al Bo; Cy Di\n\n{report}"));

        assert_eq!(
            doc.child_blocks().last().unwrap().rendered_content(),
            Some(
                " / {firstname} / {middlename} / {lastname} / {authorinitials} / Al Bo; Cy Di / 0"
            )
        );
    }

    #[test]
    fn author_entry_that_resolves_to_nothing_names_no_author() {
        // A value that is not empty as written, but that the substitutions
        // leave empty, sets `author` to nothing all the same. Each report is
        // the output of Asciidoctor 2.0.26.
        let report = "{author} / {firstname} / {middlename} / {lastname} / {authorinitials} / \
                      {authors} / {authorcount}";

        assert_eq!(
            body_text(&format!("= T\n:author: {{empty}}\n\n{report}")),
            " / {firstname} / {middlename} / {lastname} / {authorinitials} / {authors} / 0"
        );

        for entry in [":author: {empty}", ":author: pass:[]"] {
            assert_eq!(
                body_text(&format!("= T\n{entry}\n:authors: Al Bo; Cy Di\n\n{report}")),
                " / {firstname} / {middlename} / {lastname} / {authorinitials} / Al Bo; Cy Di / 0",
                "entry: {entry:?}"
            );
        }
    }

    #[test]
    fn author_entry_set_to_nothing_below_the_author_line_leaves_its_authors() {
        // Below an author line, an entry that sets `author` to nothing
        // overrides the line without naming an author, so the line's authors
        // stand: Asciidoctor keeps what the line assigned, apart from
        // `author` itself, and consults neither `authors` nor `author_1`.
        // Each report is the output of Asciidoctor 2.0.26.
        let report = "{author} / {firstname} / {middlename} / {lastname} / {authorinitials} / \
                      {authors} / {authorcount}";

        assert_eq!(
            body_text(&format!("= T\nJane Q Doe\n:author:\n\n{report}")),
            " / Jane / Q / Doe / JQD / Jane Q Doe / 1"
        );

        for entries in [
            ":author:\n:authors: Al Bo; Cy Di",
            ":authors: Al Bo; Cy Di\n:author:",
            ":author: {empty}\n:authors: Al Bo; Cy Di",
        ] {
            assert_eq!(
                body_text(&format!("= T\nJane Q Doe\n{entries}\n\n{report}")),
                " / Jane / Q / Doe / JQD / Al Bo; Cy Di / 1",
                "entries: {entries:?}"
            );
        }

        let doc = Parser::default().parse(&format!(
            "= T\nJane Q Doe; Sam Roe\n:author:\n:author_1: Al Bo\n\n{report}"
        ));

        assert_eq!(
            doc.child_blocks().last().unwrap().rendered_content(),
            Some(" / Jane / Q / Doe / JQD / Jane Q Doe, Sam Roe / 2")
        );

        let authors = doc.header().authors();
        assert_eq!(authors.len(), 2);
        // The first author's name is what `author` holds: nothing.
        assert_eq!(authors[0].name(), "");
        assert_eq!(authors[0].firstname(), "Jane");
        assert_eq!(authors[1].name(), "Sam Roe");

        // An entry *above* the line is not an override: the line leaves the
        // empty `author` as it is, and an `:authors:` entry below the line
        // still replaces the line's authors.
        assert_eq!(
            body_text(&format!("= T\n:author:\nZ W\n\n{report}")),
            " / Z / {middlename} / W / ZW / Z W / 1"
        );

        assert_eq!(
            body_text(&format!(
                "= T\n:author:\nZ W\n:authors: Al Bo; Cy Di\n\n{report}"
            )),
            "Al Bo / Al / {middlename} / Bo / AB / Al Bo, Cy Di / 2"
        );
    }

    #[test]
    fn authors_entry_that_names_no_author_outranks_indexed_authors() {
        // The same holds one step down: an `:authors:` entry that names
        // nobody (it has no value, or only empty entries) is still the one
        // that is consulted, so `author_1` is not. Each report is the output
        // of Asciidoctor 2.0.26.
        let report = "{author} / {firstname} / {middlename} / {lastname} / {authorinitials} / \
                      {authors} / {authorcount}";

        assert_eq!(
            body_text(&format!("= T\n:authors:\n:author_1: Al Bo\n\n{report}")),
            "{author} / {firstname} / {middlename} / {lastname} / {authorinitials} /  / 0"
        );

        assert_eq!(
            body_text(&format!("= T\n:authors: ;\n:author_1: Al Bo\n\n{report}")),
            "{author} / {firstname} / {middlename} / {lastname} / {authorinitials} / ; / 0"
        );

        // Below an author line, the line's authors stand.
        assert_eq!(
            body_text(&format!(
                "= T\nJane Q Doe\n:authors:\n:author_1: Al Bo\n\n{report}"
            )),
            "Jane Q Doe / Jane / Q / Doe / JQD /  / 1"
        );

        assert_eq!(
            body_text(&format!(
                "= T\nJane Q Doe\n:authors: ;\n:author_1: Al Bo\n\n{report}"
            )),
            "Jane Q Doe / Jane / Q / Doe / JQD / ; / 1"
        );
    }

    #[test]
    fn indexed_author_entry_that_names_no_author_leaves_the_author_line() {
        // An `:author_1:` entry that leaves no author to reconcile changes
        // nothing about the line's authors, as in Asciidoctor 2.0.26.
        let doc = Parser::default().parse(
            "= T\nJane Doe\n:author_1: {empty}\n\n{author} / {firstname} / {lastname} / {authorinitials} / {authors} / {authorcount}",
        );

        assert_eq!(
            doc.child_blocks().last().unwrap().rendered_content(),
            Some("Jane Doe / Jane / Doe / JD / Jane Doe / 1")
        );

        let authors = doc.header().authors();
        assert_eq!(authors.len(), 1);
        assert_eq!(authors[0].name(), "Jane Doe");
    }

    #[test]
    fn author_value_is_rebuilt_at_the_end_of_the_header() {
        // The `author` attribute holds the entry's value, as it was written,
        // until the header has been read; only then is it rebuilt from the
        // name parts. So a header line below the entry sees the value with
        // its underscores and its spacing, and the body sees the rebuilt
        // name. Each expectation is the output of Asciidoctor 2.0.26.
        assert_eq!(
            body_text("= T\n:author: Ann_Marie Doe\n:x: {author}\n\n{x} / {author}"),
            "Ann_Marie Doe / Ann Marie Doe"
        );

        assert_eq!(
            body_text("= T\n:author: Jane   Q   Doe\n:x: [{author}]\n\n{x} / [{author}]"),
            "[Jane   Q   Doe] / [Jane Q Doe]"
        );

        // The entry that is in effect at the end of the header is the one
        // that is rebuilt.
        assert_eq!(
            body_text(
                "= T\n:author: Ann_Marie Doe\n:author: Sam_my Roe\n:x: {author}\n\n{x} / {author}"
            ),
            "Sam_my Roe / Sam my Roe"
        );

        // The same goes for an entry below the author line, which overrides
        // the line, and for a value that a `pass:[…]` macro supplies.
        assert_eq!(
            body_text(
                "= T\nZ W\n:author: Ann_Marie Doe\n:x: {author}\n\n{x} / {author} / {authors}"
            ),
            "Ann_Marie Doe / Ann Marie Doe / Ann Marie Doe"
        );

        assert_eq!(
            body_text("= T\n:author: pass:q[*Ann_Marie* Doe]\n:x: {author}\n\n{x} / {author}"),
            "<strong>Ann_Marie</strong> Doe / <strong>Ann Marie</strong> Doe"
        );
    }

    #[test]
    fn author_entry_above_the_author_line_is_not_rebuilt() {
        // The author line leaves alone an `author` that an entry above it
        // has set, and the entry is then no override of the line, so its
        // value is never rebuilt from the name parts. Each expectation is the
        // output of Asciidoctor 2.0.26.
        assert_eq!(
            body_text(
                "= T\n:author: Ann_Marie Doe\nZ W\n\n{author} / {firstname} / {lastname} / {authorinitials} / {authors} / {authorcount}"
            ),
            "Ann_Marie Doe / Z / W / ZW / Z W / 1"
        );

        assert_eq!(
            body_text("= T\n:author: Jane   Q   Doe\nZ W\n\nby {author}"),
            "by Jane   Q   Doe"
        );

        assert_eq!(
            body_text("= T\n:author: pass:q[*Ann_Marie* Doe]\nZ W\n\n{author}"),
            "<strong>Ann_Marie</strong> Doe"
        );

        // A second entry below the line that says the same again changes
        // nothing; one that says something else overrides the line, and is
        // rebuilt.
        assert_eq!(
            body_text("= T\n:author: Ann_Marie Doe\nZ W\n:author: Ann_Marie Doe\n\n{author}"),
            "Ann_Marie Doe"
        );

        assert_eq!(
            body_text("= T\n:author: Ann_Marie Doe\nZ W\n:author: Bo_b Cy\n\n{author}"),
            "Bo b Cy"
        );
    }

    /// Parses `source` and returns the document title, the value of the
    /// `doctitle` attribute, and the rendered content of the last block.
    fn title_doctitle_and_body(source: &str) -> (String, String, String) {
        let doc = Parser::default().parse(source);

        (
            doc.header().title().unwrap().to_string(),
            doc.attribute_value("doctitle")
                .as_str()
                .unwrap()
                .to_string(),
            doc.child_blocks()
                .last()
                .and_then(|block| block.rendered_content())
                .unwrap_or_default()
                .to_string(),
        )
    }

    #[test]
    fn title_shows_the_author_the_header_ends_with() {
        // The title is substituted against the finished header, so it shows
        // the `author` value as the end of the header leaves it, while the
        // `doctitle` attribute, which is assigned at the title line, keeps
        // the value the entry had there. Each expectation is the output of
        // Asciidoctor 2.0.26.
        let title_and_doctitle = |source: &str| {
            let (title, doctitle, body) =
                title_doctitle_and_body(&format!("{source}\n\n{{doctitle}}"));

            // A reference to `doctitle` shows the attribute's value.
            assert_eq!(body, doctitle, "source: {source:?}");
            (title, doctitle)
        };

        // The entry's value is rebuilt from the name parts.
        assert_eq!(
            title_and_doctitle(":author: Ann_Marie Doe\n= By {author}"),
            (
                "By Ann Marie Doe".to_string(),
                "By Ann_Marie Doe".to_string()
            )
        );

        // An entry above an author line is not rebuilt.
        assert_eq!(
            title_and_doctitle(":author: Ann_Marie Doe\n= By {author}\nZ W"),
            (
                "By Ann_Marie Doe".to_string(),
                "By Ann_Marie Doe".to_string()
            )
        );

        // An entry below the title replaces the one above it, or unsets it.
        assert_eq!(
            title_and_doctitle(":author: Ann_Marie Doe\n= By {author}\n:author: Sam_my Roe"),
            ("By Sam my Roe".to_string(), "By Ann_Marie Doe".to_string())
        );

        assert_eq!(
            title_and_doctitle(":author: Ann Doe\n= By {author}\n:author: Sam Roe"),
            ("By Sam Roe".to_string(), "By Ann Doe".to_string())
        );

        assert_eq!(
            title_and_doctitle(":author: Ann_Marie Doe\n= By {author}\n:!author:"),
            ("By {author}".to_string(), "By Ann_Marie Doe".to_string())
        );

        // `authors` is assigned at the end of the header, which the title
        // sees and the `doctitle` attribute does not.
        assert_eq!(
            title_and_doctitle(":author: Ann_Marie Doe\n= By {authors}"),
            ("By Ann Marie Doe".to_string(), "By {authors}".to_string())
        );
    }

    #[test]
    fn title_reference_shows_the_value_the_header_ends_with() {
        // What holds for `author` holds for any attribute the title refers
        // to: an entry below the title that assigns it again, or unsets it,
        // shows in the title, and not in the `doctitle` attribute or in a
        // header line that refers to that attribute. Each expectation is the
        // output of Asciidoctor 2.0.26.
        assert_eq!(
            title_doctitle_and_body(":a: 1\n= T {a}\n:x: {doctitle}\n:a: 2\n\n{x}"),
            ("T 2".to_string(), "T 1".to_string(), "T 1".to_string())
        );

        assert_eq!(
            title_doctitle_and_body(":a: 1\n= T {a}\n:!a:\n\n{doctitle}"),
            ("T {a}".to_string(), "T 1".to_string(), "T 1".to_string())
        );
    }

    #[test]
    fn doctitle_restored_below_a_title_that_refers_to_an_attribute() {
        // A `doctitle` entry below the title that empties the attribute gives
        // way to the value the attribute held at the title line, which is not
        // the title that the end of the header builds. Each expectation is the
        // output of Asciidoctor 2.0.26.
        assert_eq!(
            title_doctitle_and_body(
                ":author: Ann_Marie Doe\n= By {author}\n:!doctitle:\n\n{doctitle} / {author}"
            ),
            (
                "By Ann Marie Doe".to_string(),
                "By Ann_Marie Doe".to_string(),
                "By Ann_Marie Doe / Ann Marie Doe".to_string()
            )
        );

        assert_eq!(
            title_doctitle_and_body(
                ":a: 1\n= T {a}\n:a: 2\n:doctitle:\n:seen: [{doctitle}]\n\n{seen} / {doctitle}"
            ),
            ("T 2".to_string(), "T 1".to_string(), "[] / T 1".to_string())
        );
    }

    #[test]
    fn authors_agree_with_the_author_attributes() {
        // `Document::authors()` gives what the attributes hold when the header
        // ends, as Asciidoctor's `Document#authors` does (issue #1770). Each
        // author is name / firstname / middlename / lastname / initials /
        // email, with a `-` for a part the author does not have, and is what
        // Asciidoctor 2.0.26 returns, except that its `nil` for a missing first
        // name or missing initials is an empty string here.
        fn authors(source: &str) -> Vec<String> {
            Parser::default()
                .parse(&format!("{source}\n\nx"))
                .authors()
                .iter()
                .map(|author| {
                    [
                        author.name(),
                        author.firstname(),
                        author.middlename().unwrap_or("-"),
                        author.lastname().unwrap_or("-"),
                        &author.initials(),
                        author.email().unwrap_or("-"),
                    ]
                    .join(" / ")
                })
                .collect()
        }

        for (source, expected) in [
            // An entry above the author line decides `author` alone.
            (
                "= T\n:author: Entry Author\nLine Q Writer <l@x.y>",
                &["Entry Author / Line / Q / Writer / LQW / l@x.y"][..],
            ),
            (
                ":author: Entry Author\n= T\nLine Writer; Sam Roe",
                &[
                    "Entry Author / Line / - / Writer / LW / -",
                    "Sam Roe / Sam / - / Roe / SR / -",
                ],
            ),
            // One below the line replaces its author, but a part that the new
            // name does not have keeps the line's value.
            (
                "= T\nLine Q Writer <l@x.y>\n:author: Al Bo",
                &["Al Bo / Al / Q / Bo / AB / l@x.y"],
            ),
            (
                "= T\nLine Writer\n:author: Al Bo\n:email: a@b.c",
                &["Al Bo / Al / - / Bo / AB / a@b.c"],
            ),
            // Entries for the parts of a name.
            (
                "= T\nLine Q Writer\n:firstname: F\n:middlename!:\n:lastname: L\n:email: e@x.y",
                &["Line Q Writer / F / - / L / LQW / e@x.y"],
            ),
            (
                "= T\nLine Writer <l@x.y>\n:authorinitials: XYZ\n:email!:",
                &["Line Writer / Line / - / Writer / XYZ / -"],
            ),
            (
                "= T\nLine Writer\n:firstname!:\n:authorinitials!:",
                &["Line Writer /  / - / Writer /  / -"],
            ),
            (
                "= T\nLine Writer; Sam Roe\n:lastname_2: Doe\n:email_2: s@x.y",
                &[
                    "Line Writer / Line / - / Writer / LW / -",
                    "Sam Roe / Sam / - / Doe / SR / s@x.y",
                ],
            ),
            // With no `author` there are no authors.
            ("= T\nLine Writer; Sam Roe\n:author!:", &[]),
        ] {
            assert_eq!(authors(source), expected, "{source}");
        }
    }

    #[test]
    fn authors_keep_raw_values_that_the_attributes_did_not_replace() {
        fn raw(source: &str) -> [String; 4] {
            let doc = Parser::default().parse(source);
            let author = &doc.authors()[0];

            [
                author.name().to_owned(),
                author.raw_name().to_owned(),
                author.raw_firstname().to_owned(),
                author.raw_lastname().unwrap_or("-").to_owned(),
            ]
        }

        for (source, expected) in [
            // The entry's text, as it was written.
            (
                "= T\n:author: Tom &  Jerry\nLine Writer",
                ["Tom &amp;  Jerry", "Tom &  Jerry", "Line", "Writer"],
            ),
            (
                "= T\n:n: Tom\n:author: {n} & Jerry\nLine Writer",
                ["Tom &amp; Jerry", "Tom & Jerry", "Line", "Writer"],
            ),
            // A macro stands as its own substitutions leave it.
            (
                "= T\n:author: pass:[Tom & Jerry]\nLine Writer",
                ["Tom & Jerry", "Tom & Jerry", "Line", "Writer"],
            ),
            // An email in the entry's value is not part of the name.
            (
                "= T\n:author: Jane Doe <j@x.y>\nLine Writer",
                ["Jane Doe", "Jane Doe", "Line", "Writer"],
            ),
            // So does an entry for a name part.
            (
                "= T\nLine Writer\n:lastname: R&D",
                ["Line Writer", "Line Writer", "Line", "R&D"],
            ),
        ] {
            assert_eq!(raw(source), expected, "{source}");
        }

        // An entry whose value the API outranks is not consulted.
        let doc = Parser::default()
            .with_intrinsic_attribute("author", "Api Author", ModificationContext::ApiOnly)
            .parse("= T\n:author: Tom & Jerry\nLine Writer");

        assert_eq!(doc.authors()[0].name(), "Api Author");
        assert_eq!(doc.authors()[0].raw_name(), "Api Author");
    }

    #[test]
    fn author_unset_after_entry_leaves_authors_unset() {
        // A later `:author!:` removes the single author, so the combined
        // `authors` attribute must not be materialized from the earlier entry.
        let doc = Parser::default().parse(":author: Jane Doe\n:author!:\n\nBody.");

        assert_eq!(doc.attribute_value("author"), InterpretedValue::Unset);
        assert_eq!(doc.attribute_value("authors"), InterpretedValue::Unset);
        assert!(doc.authors().is_empty());
    }

    /// What a document's body reports in the tests below, to show the author
    /// attributes its header ends up with. An attribute that is not set is
    /// left as a reference.
    const AUTHOR_REPORT: &str = "{author} / {firstname} / {middlename} / {lastname} / \
                                 {authorinitials} / {authors} / {authorcount}";

    /// Asserts, for each pair of a header and a report, that the body of a
    /// document with that header reports just that. Every report in the tests
    /// that use this is the output of Asciidoctor 2.0.26.
    fn assert_author_reports(cases: &[(&str, &str)]) {
        for (header, expected) in cases {
            assert_eq!(
                body_text(&format!("{header}\n\n{AUTHOR_REPORT}")),
                *expected,
                "header: {header:?}"
            );
        }
    }

    #[test]
    fn author_unset_after_entry_leaves_no_name_parts() {
        // The name parts and the initials follow from the `author` entry that
        // is in effect when the header ends, so an entry that is unset again
        // leaves none of them behind.
        const NONE: &str = "{author} / {firstname} / {middlename} / {lastname} / \
                            {authorinitials} / {authors} / 0";

        assert_author_reports(&[
            ("= T\n:author: Jane Q Doe\n:!author:", NONE),
            ("= T\n:author: Jane Q Doe\n:author!:", NONE),
            (":author: Jane Q Doe\n:!author:", NONE),
            ("= T\n:Author: Jane Q Doe\n:!AUTHOR:", NONE),
            ("= T\n:author: Cher\n:!author:", NONE),
            ("= T\n:author: pass:q[*Jane* Doe]\n:!author:", NONE),
            // Nor does an entry that sets `author` to nothing name anyone.
            (
                "= T\n:author: Jane Q Doe\n:author:",
                " / {firstname} / {middlename} / {lastname} / {authorinitials} / {authors} / 0",
            ),
        ]);

        let doc = Parser::default().parse("= T\n:author: Jane Q Doe\n:!author:\n\nBody.");

        for name in ["firstname", "middlename", "lastname", "authorinitials"] {
            assert_eq!(doc.attribute_value(name), InterpretedValue::Unset, "{name}");
        }

        assert!(doc.authors().is_empty());
    }

    #[test]
    fn author_entry_that_is_replaced_leaves_no_name_parts() {
        // Only the last `author` entry names the author: a name part that an
        // earlier entry would have given and the last one does not (the
        // `middlename` here) is not set.
        assert_author_reports(&[
            (
                "= T\n:author: Jane Q Doe\n:author: Sam Roe",
                "Sam Roe / Sam / {middlename} / Roe / SR / Sam Roe / 1",
            ),
            (
                "= T\n:author: Jane Q Doe\n:author: Cher",
                "Cher / Cher / {middlename} / {lastname} / C / Cher / 1",
            ),
            (
                "= T\n:author: Jane Q Doe\n:!author:\n:author: Sam Roe",
                "Sam Roe / Sam / {middlename} / Roe / SR / Sam Roe / 1",
            ),
            // The same holds when `authors` or `author_1` names the authors
            // in place of an `author` entry that was unset.
            (
                "= T\n:author: Jane Q Doe\n:!author:\n:authors: Al Bo; Cy Di",
                "Al Bo / Al / {middlename} / Bo / AB / Al Bo, Cy Di / 2",
            ),
            (
                "= T\n:authors: Al Bo; Cy Di\n:author: Jane Q Doe\n:!author:",
                "Al Bo / Al / {middlename} / Bo / AB / Al Bo, Cy Di / 2",
            ),
            (
                "= T\n:author: Jane Q Doe\n:!author:\n:author_1: Al Bo",
                "Al Bo / Al / {middlename} / Bo / AB / Al Bo / 1",
            ),
        ]);
    }

    #[test]
    fn author_entry_outranks_explicit_name_part_entries() {
        assert_author_reports(&[
            // The name parts of the `author` entry replace an explicit entry
            // for one, whether that entry is above or below it, …
            (
                "= T\n:firstname: F\n:author: Jane Q Doe",
                "Jane Q Doe / Jane / Q / Doe / JQD / Jane Q Doe / 1",
            ),
            (
                "= T\n:author: Jane Q Doe\n:firstname: F",
                "Jane Q Doe / Jane / Q / Doe / JQD / Jane Q Doe / 1",
            ),
            (
                "= T\n:author: Jane Q Doe\n:lastname: L",
                "Jane Q Doe / Jane / Q / Doe / JQD / Jane Q Doe / 1",
            ),
            (
                "= T\n:author: Jane Q Doe\n:!middlename:",
                "Jane Q Doe / Jane / Q / Doe / JQD / Jane Q Doe / 1",
            ),
            // … but a part that the author's name does not have stays as the
            // explicit entry left it.
            (
                "= T\n:author: Jane Doe\n:middlename: M",
                "Jane Doe / Jane / M / Doe / JD / Jane Doe / 1",
            ),
            // Once the `author` entry is unset, the explicit entry is all
            // there is.
            (
                "= T\n:firstname: F\n:author: Jane Q Doe\n:!author:",
                "{author} / F / {middlename} / {lastname} / {authorinitials} / {authors} / 0",
            ),
            (
                "= T\n:author: Jane Q Doe\n:firstname: F\n:!author:",
                "{author} / F / {middlename} / {lastname} / {authorinitials} / {authors} / 0",
            ),
            (
                "= T\n:author: Jane Q Doe\n:!author:\n:firstname: F",
                "{author} / F / {middlename} / {lastname} / {authorinitials} / {authors} / 0",
            ),
        ]);
    }

    #[test]
    fn explicit_authorinitials_and_an_author_entry() {
        assert_author_reports(&[
            // An explicit `authorinitials` entry outlives the `author` entry,
            // on either side of it and however its name is written, …
            (
                "= T\n:authorinitials: XX\n:author: Jane Q Doe",
                "Jane Q Doe / Jane / Q / Doe / XX / Jane Q Doe / 1",
            ),
            (
                "= T\n:author: Jane Q Doe\n:authorinitials: XX",
                "Jane Q Doe / Jane / Q / Doe / XX / Jane Q Doe / 1",
            ),
            (
                "= T\n:Author Initials: XX\n:author: Jane Q Doe",
                "Jane Q Doe / Jane / Q / Doe / XX / Jane Q Doe / 1",
            ),
            // … and it outlives an `author` entry that is unset.
            (
                "= T\n:authorinitials: XX\n:author: Jane Q Doe\n:!author:",
                "{author} / {firstname} / {middlename} / {lastname} / XX / {authors} / 0",
            ),
            (
                "= T\n:author: Jane Q Doe\n:authorinitials: XX\n:!author:",
                "{author} / {firstname} / {middlename} / {lastname} / XX / {authors} / 0",
            ),
            // Without an author line, an `authorinitials` entry that is unset
            // is no entry at all: the `author` entry gives its own initials.
            (
                "= T\n:author: Jane Q Doe\n:!authorinitials:",
                "Jane Q Doe / Jane / Q / Doe / JQD / Jane Q Doe / 1",
            ),
            (
                "= T\n:authorinitials: XX\n:!authorinitials:\n:author: Jane Q Doe",
                "Jane Q Doe / Jane / Q / Doe / JQD / Jane Q Doe / 1",
            ),
        ]);
    }

    #[test]
    fn authorinitials_between_author_line_and_author_entry() {
        // An `author` entry below the author line gives its own initials
        // unless `authorinitials` has changed since the line was read. So an
        // entry above the line, or one that repeats the line's initials, does
        // not hold them, while one that unsets them below the line does.
        assert_author_reports(&[
            (
                "= T\n:authorinitials: XX\nJane Doe\n:author: Sam Roe",
                "Sam Roe / Sam / {middlename} / Roe / SR / Sam Roe / 1",
            ),
            (
                "= T\nJane Doe\n:authorinitials: XX\n:author: Sam Roe",
                "Sam Roe / Sam / {middlename} / Roe / XX / Sam Roe / 1",
            ),
            (
                "= T\nJane Doe\n:author: Sam Roe\n:authorinitials: XX",
                "Sam Roe / Sam / {middlename} / Roe / XX / Sam Roe / 1",
            ),
            (
                "= T\nJane Doe\n:authorinitials: JD\n:author: Sam Roe",
                "Sam Roe / Sam / {middlename} / Roe / SR / Sam Roe / 1",
            ),
            (
                "= T\nJane Doe\n:!authorinitials:\n:author: Sam Roe",
                "Sam Roe / Sam / {middlename} / Roe / {authorinitials} / Sam Roe / 1",
            ),
        ]);
    }

    #[test]
    fn author_unset_beside_the_author_line() {
        assert_author_reports(&[
            // Unsetting `author` below the author line removes that attribute
            // alone: the line's name parts stay, …
            (
                "= T\nJane Doe\n:!author:",
                "{author} / Jane / {middlename} / Doe / JD / Jane Doe / 1",
            ),
            // … and they are the line's even when an `author` entry stood
            // between the two.
            (
                "= T\nJane Q Doe\n:author: Sam Roe\n:!author:",
                "{author} / Jane / Q / Doe / JQD / Jane Q Doe / 1",
            ),
            (
                "= T\nJane Q Doe; Sam Roe\n:author: Al Bo\n:!author:",
                "{author} / Jane / Q / Doe / JQD / Jane Q Doe, Sam Roe / 2",
            ),
            // An entry that follows the unset one replaces the line as usual,
            // keeping the `middlename` that only the line gave.
            (
                "= T\nJane Q Doe\n:author: Sam Roe\n:!author:\n:author: Al Bo",
                "Al Bo / Al / Q / Bo / AB / Al Bo / 1",
            ),
            (
                "= T\nJane Doe\n:author: Sam Roe\n:firstname: F",
                "Sam Roe / Sam / {middlename} / Roe / SR / Sam Roe / 1",
            ),
            // An `author` entry above the line gives no name part, whether it
            // is still set when the line is read or not.
            (
                "= T\n:author: X Q Y\nZ W",
                "X Q Y / Z / {middlename} / W / ZW / Z W / 1",
            ),
            (
                "= T\n:author: X Q Y\n:!author:\nZ W",
                "Z W / Z / {middlename} / W / ZW / Z W / 1",
            ),
            (
                "= T\n:author: X Q Y\nZ W\n:!author:",
                "{author} / Z / {middlename} / W / ZW / Z W / 1",
            ),
        ]);
    }

    #[test]
    fn author_entry_name_parts_are_assigned_at_the_end_of_the_header() {
        // A header line below the `author` entry does not see the name parts,
        // which are not assigned until the header ends. As in Asciidoctor, a
        // reference to one stays as written.
        assert_eq!(
            body_text(
                "= T\n:author: Jane Q Doe\n:x: {firstname}-{middlename}-{lastname}-{authorinitials}\n\n{x} / {firstname}"
            ),
            "{firstname}-{middlename}-{lastname}-{authorinitials} / Jane"
        );

        assert_eq!(
            body_text(
                "= T\n:author: Jane Q Doe\n:revremark: by {firstname}\n\n{revremark} / {firstname}"
            ),
            "by {firstname} / Jane"
        );

        assert_eq!(
            body_text(
                "= T\n:author: Jane Q Doe\n:x: {middlename}\n:author: Sam Roe\n\n{x} / {middlename}"
            ),
            "{middlename} / {middlename}"
        );
    }

    #[test]
    fn title_shows_the_author_the_header_ends_up_with() {
        // The document title resolves its references against the finished
        // header, so it shows a name part of the author that an entry below
        // the title names, …
        for source in [
            "= {firstname}'s Guide\n:author: Jane Q Doe",
            ":author: Jane Q Doe\n= {firstname}'s Guide",
        ] {
            let doc = Parser::default().parse(source);
            assert_eq!(
                doc.header().title(),
                Some("Jane&#8217;s Guide"),
                "{source:?}"
            );

            // The `doctitle` attribute keeps the reference, as in Asciidoctor.
            assert_eq!(
                doc.attribute_value("doctitle"),
                InterpretedValue::Value("{firstname}'s Guide"),
                "{source:?}"
            );
        }

        // … whichever attribute entries name that author, …
        let doc = Parser::default().parse("= {firstname}'s Guide\n:authors: Al Bo; Cy Di");
        assert_eq!(doc.header().title(), Some("Al&#8217;s Guide"));

        let doc = Parser::default().parse("= By {authors} ({authorinitials})\n:author: Jane Q Doe");
        assert_eq!(doc.header().title(), Some("By Jane Q Doe (JQD)"));

        // … and none of an author whose entry is unset again.
        let doc = Parser::default().parse("= {firstname}'s Guide\n:author: Jane Q Doe\n:!author:");
        assert_eq!(doc.header().title(), Some("{firstname}'s Guide"));
    }

    /// The `author`, `firstname`, `middlename`, `lastname`, `authorinitials`
    /// and `authors` attributes, as a paragraph shows them.
    fn author_attributes(source: &str) -> String {
        const REFERENCES: &str = "{author} / {firstname} / {middlename} / {lastname} / \
                                  {authorinitials} / {authors}";

        let doc = Parser::default().parse(&format!("{source}\n\n{REFERENCES}"));
        rendered_paragraphs(&doc).concat()
    }

    #[test]
    fn repeated_spaces_in_a_pass_macro_author_entry_are_condensed() {
        // Expected values are Asciidoctor 2.0.26's.
        for (source, expected) in [
            (
                "= T\n:author: pass:[Jane   Q   Doe]",
                "Jane Q Doe / Jane / Q / Doe / JQD / Jane Q Doe",
            ),
            (
                "= T\nLine Author\n:author: pass:[Jane_X   Q   Doe]",
                "Jane X Q Doe / Jane X / Q / Doe / JQD / Jane X Q Doe",
            ),
            (
                ":author: pass:a[Jane   {empty}   Doe]",
                "Jane Doe / Jane / {middlename} / Doe / JD / Jane Doe",
            ),
            // One whose substitutions gave it markup keeps them.
            (
                "= T\n:author: pass:q[Jane   *Q*   Doe]",
                "Jane   <strong>Q</strong>   Doe / Jane / Q / Doe / JQD / \
                 Jane   <strong>Q</strong>   Doe",
            ),
        ] {
            assert_eq!(author_attributes(source), expected, "{source}");
        }
    }

    #[test]
    fn email_in_author_entry_follows_the_entry() {
        // The email in the value of an `author` entry is assigned with the
        // entry's name parts, so it does not outlive the entry either. (That
        // such an entry sets `email` at all is this crate's own; Asciidoctor
        // takes an email from the author line only. `email` is nonetheless
        // what Asciidoctor has it in each case here.)
        let email = |source: &str| {
            let doc = Parser::default().parse(source);
            doc.attribute_value("email").into_owned()
        };

        assert_eq!(
            email("= T\n:author: Jane Q Doe <jane@example.com>\n:!author:"),
            InterpretedValue::Unset
        );
        assert_eq!(
            email("= T\n:author: Jane Doe <jane@example.com>\n:author: Sam Roe"),
            InterpretedValue::Unset
        );

        // An explicit `email` entry above an entry that is unset is kept.
        assert_eq!(
            email("= T\n:email: e@example.com\n:author: Jane Doe <jane@example.com>\n:!author:"),
            InterpretedValue::Value("e@example.com")
        );

        // An `email` entry below the `author` entry has the last word.
        assert_eq!(
            email("= T\n:author: Jane Doe <jane@example.com>\n:!email:"),
            InterpretedValue::Unset
        );

        let doc = Parser::default()
            .parse("= T\n:author: Jane Doe <jane@example.com>\n:email: e@example.com");

        assert_eq!(
            doc.attribute_value("email"),
            InterpretedValue::Value("e@example.com")
        );
        assert_eq!(doc.authors()[0].email(), Some("e@example.com"));

        // Like the name parts, the email is not there for a later header line.
        let doc = Parser::default().parse("= T\n:author: Jane Doe <jane@example.com>\n:x: {email}");
        assert_eq!(doc.attribute_value("x"), InterpretedValue::Value("{email}"));
    }

    #[test]
    fn explicit_authorinitials_not_preserved_for_indexed_or_authors_forms() {
        // The explicit-`:authorinitials:` override is honored only for a single
        // `:author:` entry. For the indexed `author_N` form (and, as tested
        // elsewhere, the `:authors:` form) the derived initials overwrite it,
        // matching Asciidoctor (see [`set_author_metadata`]).
        let doc =
            Parser::default().parse("= T\n:authorinitials: DOC\n:author_1: Doc Writer\n\nBody.");

        assert_eq!(
            doc.attribute_value("author"),
            InterpretedValue::Value("Doc Writer")
        );
        assert_eq!(
            doc.attribute_value("authorinitials"),
            InterpretedValue::Value("DW")
        );
    }

    /// Parses `source`, whose last paragraph reports the author attributes, and
    /// returns that paragraph.
    fn author_report(parser: Parser, source: &str) -> String {
        const REPORT: &str =
            "{authorcount}|{author}|{firstname}|{middlename}|{lastname}|{authorinitials}|{authors}";

        let mut parser = parser;
        let doc = parser.parse(&format!("{source}{REPORT}"));
        rendered_paragraphs(&doc).pop().unwrap()
    }

    #[test]
    fn an_author_from_the_api_is_the_documents_author() {
        // Each expectation is Asciidoctor's.
        for (author, expected) in [
            ("Jane Doe", "1|Jane Doe|Jane|{middlename}|Doe|JD|Jane Doe"),
            (
                "Ann_Marie van der Doe",
                "1|Ann Marie van der Doe|Ann Marie|van|der Doe|Avd|Ann Marie van der Doe",
            ),
            ("{x} Doe", "1|{x} Doe|{x}|{middlename}|Doe|{D|{x} Doe"),
            (
                "Jane <b>Doe</b>",
                "1|Jane <b>Doe</b>|Jane|{middlename}|Doe|JD|Jane <b>Doe</b>",
            ),
            (
                "",
                "0||{firstname}|{middlename}|{lastname}|{authorinitials}|{authors}",
            ),
        ] {
            for ctx in [ModificationContext::ApiOnly, ModificationContext::Anywhere] {
                for header in ["", "= T\n\n"] {
                    let parser = Parser::default().with_intrinsic_attribute("author", author, ctx);

                    assert_eq!(
                        author_report(parser, header),
                        expected,
                        "{author:?} {header:?}"
                    );
                }
            }
        }

        let doc = Parser::default()
            .with_intrinsic_attribute("author", "Jane Doe", ModificationContext::ApiOnly)
            .parse("= T\n\nx");
        assert_eq!(doc.authors().len(), 1);
        assert_eq!(doc.authors()[0].lastname(), Some("Doe"));

        // Initials that the API set are kept.
        let parser = Parser::default()
            .with_intrinsic_attribute("author", "Jane Doe", ModificationContext::ApiOnly)
            .with_intrinsic_attribute("authorinitials", "ZZ", ModificationContext::ApiOnly);
        assert_eq!(
            author_report(parser, ""),
            "1|Jane Doe|Jane|{middlename}|Doe|ZZ|Jane Doe"
        );
    }

    #[test]
    fn an_author_locked_through_the_api_outranks_an_author_entry() {
        // Issue #1866. Each expectation is Asciidoctor's.
        for (author, header, expected) in [
            (
                "X Y",
                "= T\n:author: C D\n\n",
                "1|X Y|X|{middlename}|Y|XY|X Y",
            ),
            (
                "X Y",
                "= T\n:author: Jane <j@x.org>\n\n",
                "1|X Y|X|{middlename}|Y|XY|X Y",
            ),
            ("X Y", "= T\n:!author:\n\n", "1|X Y|X|{middlename}|Y|XY|X Y"),
            ("X Y", ":author: C D\n\n", "1|X Y|X|{middlename}|Y|XY|X Y"),
            (
                "",
                "= T\n:author: C D\n\n",
                "0||{firstname}|{middlename}|{lastname}|{authorinitials}|{authors}",
            ),
        ] {
            let parser = Parser::default().with_intrinsic_attribute(
                "author",
                author,
                ModificationContext::ApiOnly,
            );

            assert_eq!(
                author_report(parser, header),
                expected,
                "{author:?} {header:?}"
            );
        }

        let doc = Parser::default()
            .with_intrinsic_attribute("author", "X Y", ModificationContext::ApiOnly)
            .parse("= T\n:author: Jane <j@x.org>");

        assert_eq!(doc.authors().len(), 1);
        assert_eq!(doc.authors()[0].name(), "X Y");
        assert_eq!(doc.authors()[0].email(), None);
        assert_eq!(doc.attribute_value("email"), InterpretedValue::Unset);

        assert_eq!(
            doc.warnings().next().unwrap().kind,
            WarningKind::AttributeValueIsLocked {
                name: "author".to_owned()
            }
        );
    }

    #[test]
    fn an_email_locked_through_the_api_outranks_one_in_an_author_entry() {
        let doc = Parser::default()
            .with_intrinsic_attribute("email", "api@example.org", ModificationContext::ApiOnly)
            .parse("= T\n:author: Jane Doe <jane@example.org>");

        assert_eq!(doc.authors()[0].name(), "Jane Doe");
        assert_eq!(doc.authors()[0].email(), Some("api@example.org"));

        assert_eq!(
            doc.attribute_value("email"),
            InterpretedValue::Value("api@example.org")
        );
    }

    #[test]
    fn a_cell_with_no_author_line_has_the_one_author_it_inherits() {
        // Each expectation is Asciidoctor's.
        for title in ["", "= Cell\n\n"] {
            let doc = Parser::default().parse(&format!(
                "= Doc\nJane Doe; Ann Lee\n\n|===\na|\n{title}n={{authorcount}} {{authors}} {{author_2}}\n|===\n\nafter={{authorcount}} {{authors}}"
            ));
            assert_rendered_contains(&doc, "n=1 Jane Doe Ann Lee");
            assert_rendered_contains(&doc, "after=2 Jane Doe, Ann Lee");
        }
    }

    #[test]
    fn indexed_author_entries_need_a_title_line() {
        let entries = ":author_1: Jane Doe\n:author_2: Ann Lee\n\n";
        let unnamed = "0|{author}|{firstname}|{middlename}|{lastname}|{authorinitials}|{authors}";

        // Each expectation is Asciidoctor's.
        assert_eq!(author_report(Parser::default(), entries), unnamed);
        assert_eq!(
            author_report(Parser::default(), &format!("= T\n{entries}")),
            "2|Jane Doe|Jane|{middlename}|Doe|JD|Jane Doe, Ann Lee"
        );
    }

    #[test]
    fn a_demoted_title_line_leaves_the_document_without_an_author() {
        // Each expectation is Asciidoctor's.
        assert_eq!(
            author_report(
                Parser::default(),
                ":author: Jane Doe\n.Block title\n= T\n\n"
            ),
            "0|Jane Doe|{firstname}|{middlename}|{lastname}|{authorinitials}|{authors}"
        );

        let doc = Parser::default().parse(":author: Jane Doe\n.Block title\n= T\n\nx");
        assert!(doc.authors().is_empty());

        // A block title with no title line below it demotes nothing.
        assert_eq!(
            author_report(Parser::default(), ":author: Jane Doe\n.Block title\n"),
            "1|Jane Doe|Jane|{middlename}|Doe|JD|Jane Doe"
        );
    }

    #[test]
    fn an_empty_author_entry_below_a_line_that_starts_with_an_unnamed_author() {
        // Each expectation is Asciidoctor's, but that it keeps the empty name
        // in `authors` in the second one.
        assert_eq!(
            author_report(Parser::default(), "= T\n{empty}; Jane Doe\n:author:\n\n"),
            "1|Jane Doe|Jane|{middlename}|Doe|JD|Jane Doe"
        );

        // The entry is what counts when the line's first author has a name.
        assert_eq!(
            author_report(Parser::default(), "= T\nJane Doe; {empty}\n:author:\n\n"),
            "2||Jane|{middlename}|Doe|JD|Jane Doe"
        );
    }

    #[test]
    fn an_unnamed_author_is_deliberately_not_kept() {
        // Asciidoctor treats an entry that resolves to nothing as an author
        // until the header ends, which leaves traces this crate does not copy
        // (issue #1726): the attributes of a position past the final count, a
        // `{` for the initials, and empty names in `authors`. Nor does it
        // count an entry that is only whitespace (issue #1732).
        for (line, count, authors) in [
            ("A B; {empty}; C D", 2, "A B, C D"),
            ("Jane Doe;  ; Ann Lee", 2, "Jane Doe, Ann Lee"),
        ] {
            let doc = Parser::default().parse(&format!("= T\n{line}\n\nx"));
            assert_eq!(doc.authors().len(), count);
            assert_eq!(
                doc.attribute_value("authors"),
                InterpretedValue::Value(authors)
            );
            assert_eq!(doc.attribute_value("author_3"), InterpretedValue::Unset);
        }

        let doc = Parser::default().parse("= T\n{empty}; {empty}\n\nx");
        assert!(doc.authors().is_empty());
        assert_eq!(
            doc.attribute_value("authorinitials"),
            InterpretedValue::Unset
        );
    }

    #[test]
    fn an_author_entry_that_is_only_spaces_is_deliberately_not_an_author() {
        // Asciidoctor counts an entry whose value resolves to spaces as an
        // author with an empty name, so that `{authorcount}` is `1`. This crate
        // does not keep an unnamed author (issue #1774, item 7; see also the
        // test above).
        for (entry, author) in [
            (":author: {empty} {empty}", " "),
            (":author: {sp}", " "),
            (":author: pass:[ ]", " "),
            (":authors: {empty} {empty}", "{author}"),
            (":author_1: {empty} {empty}", "{author}"),
        ] {
            let source = format!("= T\n{entry}\n\nx{{author}}x {{firstname}} {{authorcount}}");
            let doc = Parser::default().parse(&source);

            assert!(doc.authors().is_empty(), "{entry}");
            assert_eq!(
                rendered_paragraphs(&doc).concat(),
                format!("x{author}x {{firstname}} 0"),
                "{entry}"
            );
        }

        // Below an author line, the line's author stands, though as ever the
        // entry decides `author`.
        let doc = Parser::default().parse("= T\nLine Author\n:author: {sp}\n\n{lastname}");
        assert_eq!(doc.authors().len(), 1);
        assert_eq!(doc.authors()[0].name(), " ");
        assert_eq!(doc.authors()[0].lastname(), Some("Author"));

        // A space at the end of the name gives no empty last name either.
        let doc = Parser::default().parse("= T\n:author: Jane {empty}\n\n{lastname}");
        assert_eq!(doc.authors()[0].name(), "Jane");
        assert_eq!(doc.authors()[0].lastname(), None);
    }

    #[test]
    fn authors_attribute_splits_into_indexed_authors() {
        // A semicolon-separated `:authors:` entry populates the author list and
        // the derived per-author attributes.
        let doc = Parser::default().parse(":authors: Jane Doe; John Q. Smith\n\nBody.");

        assert_eq!(doc.authors().len(), 2);
        assert_eq!(
            doc.attribute_value("authors"),
            InterpretedValue::Value("Jane Doe, John Q. Smith")
        );
        assert_eq!(
            doc.attribute_value("author"),
            InterpretedValue::Value("Jane Doe")
        );
        assert_eq!(
            doc.attribute_value("author_2"),
            InterpretedValue::Value("John Q. Smith")
        );
        assert_eq!(
            doc.attribute_value("middlename_2"),
            InterpretedValue::Value("Q.")
        );
        assert_eq!(
            doc.attribute_value("authorinitials_2"),
            InterpretedValue::Value("JQS")
        );
    }

    #[test]
    fn authors_attribute_attaches_companion_emails_and_base_middlename() {
        // Companion `:email_N:` entries attach to each split author (`email_1`
        // also fills the base `email`), and the first author's middle name
        // lands on the unsuffixed `middlename`.
        let doc = Parser::default().parse(
            ":authors: Jane Q. Doe; John Smith\n:email_1: jane@example.com\n:email_2: john@example.com\n\nBody.",
        );

        let authors = doc.authors();
        assert_eq!(authors.len(), 2);
        assert_eq!(authors.first().unwrap().email(), Some("jane@example.com"));
        assert_eq!(authors.get(1).unwrap().email(), Some("john@example.com"));

        assert_eq!(
            doc.attribute_value("middlename"),
            InterpretedValue::Value("Q.")
        );
        assert_eq!(
            doc.attribute_value("email"),
            InterpretedValue::Value("jane@example.com")
        );
        assert_eq!(
            doc.attribute_value("email_2"),
            InterpretedValue::Value("john@example.com")
        );
    }

    #[test]
    fn authors_attribute_semicolon_without_space_is_one_author() {
        // A semicolon that is not followed by a space (or the end of the value)
        // does not separate authors.
        let doc = Parser::default().parse(":authors: Joe Doe;Smith Johnson\n\nBody.");

        assert_eq!(doc.authors().len(), 1);
        assert_eq!(
            doc.attribute_value("authorcount"),
            InterpretedValue::Value("1")
        );
    }

    #[test]
    fn authors_attribute_single_name_authors_and_trailing_separator() {
        // Single-name authors carry no last name, and a trailing `;` (a
        // separator at the end of the value) contributes no extra author.
        let doc = Parser::default().parse(":authors: Cher; Madonna;\n\nBody.");

        assert_eq!(doc.authors().len(), 2);
        assert_eq!(
            doc.attribute_value("authors"),
            InterpretedValue::Value("Cher, Madonna")
        );
        assert_eq!(
            doc.attribute_value("author"),
            InterpretedValue::Value("Cher")
        );
        assert_eq!(doc.attribute_value("lastname"), InterpretedValue::Unset);
        assert_eq!(
            doc.attribute_value("authorinitials"),
            InterpretedValue::Value("C")
        );
        assert_eq!(
            doc.attribute_value("author_2"),
            InterpretedValue::Value("Madonna")
        );
        assert_eq!(doc.attribute_value("lastname_2"), InterpretedValue::Unset);
        assert_eq!(
            doc.attribute_value("authorcount"),
            InterpretedValue::Value("2")
        );
    }

    #[test]
    fn authors_attribute_with_only_empty_entries_yields_no_authors() {
        // An `:authors:` value that splits into only empty entries resolves to
        // no authors, so the derived attributes stay unset and
        // `authorcount` is 0.
        let doc = Parser::default().parse(":authors: ;\n\nBody.");

        assert!(doc.authors().is_empty());
        assert_eq!(doc.attribute_value("author"), InterpretedValue::Unset);
        assert_eq!(
            doc.attribute_value("authorcount"),
            InterpretedValue::Value("0")
        );

        // With no authors resolved, the raw `authors` value is left as written
        // (never rewritten to a comma-joined list) — matching Asciidoctor,
        // whose `process_authors` returns only `authorcount` for an
        // all-empty value.
        assert_eq!(doc.attribute_value("authors"), InterpretedValue::Value(";"));
    }

    #[test]
    fn author_attribute_takes_precedence_over_authors() {
        // A base `:author:` entry wins over a semicolon-separated `:authors:`
        // entry (matching Asciidoctor's `if author … elsif authors` order), so
        // only the single author is resolved.
        let doc = Parser::default()
            .parse(":author: Solo Writer\n:authors: Jane Doe; John Smith\n\nBody.");

        assert_eq!(doc.authors().len(), 1);
        assert_eq!(
            doc.attribute_value("author"),
            InterpretedValue::Value("Solo Writer")
        );
        assert_eq!(doc.attribute_value("author_2"), InterpretedValue::Unset);
    }

    #[test]
    fn author_unset_after_being_assigned_yields_no_authors() {
        // A later `:author!:` unsets the attribute; the resolved author list
        // must reflect the removal, not the earlier assignment.
        let doc = Parser::default().parse("= Title\n:author: Jane Doe\n:author!:\n\nBody.");

        assert_eq!(doc.attribute_value("author"), InterpretedValue::Unset);
        assert!(doc.authors().is_empty());
    }

    #[test]
    fn authors_entry_replacing_a_longer_implicit_list_leaves_stale_attributes() {
        // When a differing `:authors:` entry replaces a *longer* implicit
        // author line, the reconciliation re-derives only the
        // replacement authors' attributes. Attributes the implicit line
        // set that the replacement does not are left in place: a
        // trailing `author_N` (and its name parts) beyond the shorter
        // list, and the base `email` / `middlename` when the
        // replacement's first author omits them.
        //
        // This is not a gap in the port — it is exactly Asciidoctor's behavior.
        // Its `parse_header_metadata` reconciles with `doc_attrs.update
        // author_metadata`, a merge that overwrites the keys the replacement
        // supplies and never deletes the ones it omits, so `{author_3}` (and
        // the stale `email` / `middlename`) survive alongside an
        // `authorcount` that reflects the shorter list. Verified
        // byte-for-byte against Asciidoctor 2.0.26; there is no
        // upstream test for this shrinking case, so this one
        // pins the parity to guard against a future "cleanup" that would clear
        // the stale keys and diverge.
        let mut parser = Parser::default();
        let doc = parser.parse(
            "= T\nKismet R. Lee <kismet@example.com>; Junior Writer; Third Author\n:authors: Stuart Rackham; Dan Allen\n",
        );

        // The typed author list and `authorcount` reflect the two-author
        // replacement.
        let authors = doc.header().authors();
        assert_eq!(authors.len(), 2);
        assert_eq!(authors.first().unwrap().name(), "Stuart Rackham");
        assert_eq!(authors.get(1).unwrap().name(), "Dan Allen");
        assert_eq!(
            parser.attribute_value("authorcount"),
            InterpretedValue::Value("2")
        );

        // The replacement authors' attributes are re-derived.
        assert_eq!(
            parser.attribute_value("authors"),
            InterpretedValue::Value("Stuart Rackham, Dan Allen")
        );
        assert_eq!(
            parser.attribute_value("author_1"),
            InterpretedValue::Value("Stuart Rackham")
        );
        assert_eq!(
            parser.attribute_value("author_2"),
            InterpretedValue::Value("Dan Allen")
        );

        // Stale attributes from the longer/richer implicit list survive,
        // exactly as they do in Asciidoctor: the third author, the
        // first implicit author's email, and its middle name.
        assert_eq!(
            parser.attribute_value("author_3"),
            InterpretedValue::Value("Third Author")
        );
        assert_eq!(
            parser.attribute_value("email"),
            InterpretedValue::Value("kismet@example.com")
        );
        assert_eq!(
            parser.attribute_value("middlename"),
            InterpretedValue::Value("R.")
        );
    }

    #[test]
    fn impl_debug() {
        let doc = Parser::default().parse("= Example Title\n\nabc\n\ndef");
        let header = doc.header();

        assert_eq!(
            format!("{header:#?}"),
            r#"Header {
    title_source: Some(
        Span {
            data: "Example Title",
            line: 1,
            col: 3,
            offset: 2,
        },
    ),
    title: Some(
        "Example Title",
    ),
    doctitle: Some(
        "Example Title",
    ),
    main_title: Some(
        "Example Title",
    ),
    subtitle: None,
    id: None,
    roles: [],
    attributes: &[],
    author_line: None,
    authors: [],
    revision_line: None,
    comments: &[],
    source: Span {
        data: "= Example Title",
        line: 1,
        col: 1,
        offset: 0,
    },
}"#
        );
    }

    #[test]
    fn no_subtitle() {
        // A title without a colon-space sequence has no subtitle, and its main
        // title equals its full title.
        let doc = Parser::default().parse("= Just the Title");
        let header = doc.header();

        assert_eq!(header.title(), Some("Just the Title"));
        assert_eq!(header.main_title(), Some("Just the Title"));
        assert_eq!(header.subtitle(), None);
    }

    #[test]
    fn no_title() {
        // With no document title at all, every title accessor returns `None`.
        let doc = Parser::default().parse(":foo: bar\n\nbody");
        let header = doc.header();

        assert_eq!(header.title(), None);
        assert_eq!(header.main_title(), None);
        assert_eq!(header.subtitle(), None);
    }

    #[test]
    fn colon_without_space_is_not_a_separator() {
        // The separator is a colon *followed by a space*; a bare colon does not
        // partition the title.
        let doc = Parser::default().parse("= Ratio 3:1 Explained");
        let header = doc.header();

        assert_eq!(header.main_title(), Some("Ratio 3:1 Explained"));
        assert_eq!(header.subtitle(), None);
    }

    #[test]
    fn subtitle_available_on_document() {
        // The subtitle is reachable directly from `Document` as well as from
        // its `Header`.
        let doc = Parser::default().parse("= Main Title: Subtitle");

        assert_eq!(doc.doctitle(), Some("Main Title: Subtitle"));
        assert_eq!(doc.subtitle(), Some("Subtitle"));
    }

    #[test]
    fn separator_block_attribute_above_title() {
        // A `[separator=::]` block attribute above the title changes the
        // subtitle separator for that title.
        let doc = Parser::default().parse("[separator=::]\n= Main Title:: Subtitle");
        let header = doc.header();

        assert_eq!(header.main_title(), Some("Main Title"));
        assert_eq!(header.subtitle(), Some("Subtitle"));

        // The custom separator replaces the default: a plain colon-space no
        // longer partitions the title.
        let doc = Parser::default().parse("[separator=::]\n= Main: Title:: Subtitle");
        let header = doc.header();

        assert_eq!(header.main_title(), Some("Main: Title"));
        assert_eq!(header.subtitle(), Some("Subtitle"));
    }

    #[test]
    fn separator_attribute_entry_overrides_block_attribute() {
        // When both are present, the later assignment wins in document order.
        // Here the `:title-separator:` entry follows the block attribute.
        let doc = Parser::default()
            .parse("[separator=::]\n= Main Title;; Subtitle\n:title-separator: ;;");
        let header = doc.header();

        assert_eq!(header.main_title(), Some("Main Title"));
        assert_eq!(header.subtitle(), Some("Subtitle"));
    }

    #[test]
    fn separator_block_attribute_does_not_override_api_locked_title_separator() {
        // An API-locked `title-separator` must not be overwritten by a
        // `[separator=…]` block attribute above the title, exactly as an
        // ordinary `:title-separator:` header entry is already blocked.
        let doc = Parser::default()
            .with_intrinsic_attribute("title-separator", " -", ModificationContext::ApiOnly)
            .parse("[separator=::]\n= Main Title - *Subtitle*\nAuthor Name\n\ncontent\n");

        assert_eq!(
            doc.attribute_value("title-separator"),
            InterpretedValue::Value(" -")
        );

        let header = doc.header();
        assert_eq!(header.main_title(), Some("Main Title"));
    }

    #[test]
    fn separator_block_attribute_does_not_override_api_or_document_body_locked_title_separator() {
        // `ApiOrDocumentBody` also locks `title-separator` against a *header*
        // assignment (it may only be changed from the document body) -- the
        // `[separator=…]` block attribute above the title is itself part of
        // the header, so it must be rejected the same as `ApiOnly`.
        let doc = Parser::default()
            .with_intrinsic_attribute(
                "title-separator",
                " -",
                ModificationContext::ApiOrDocumentBody,
            )
            .parse("[separator=::]\n= Main Title - *Subtitle*\n\ncontent\n");

        assert_eq!(
            doc.attribute_value("title-separator"),
            InterpretedValue::Value(" -")
        );

        let header = doc.header();
        assert_eq!(header.main_title(), Some("Main Title"));
    }

    #[test]
    fn unrecognized_block_attribute_above_title_is_consumed() {
        // A well-formed block attribute line above the document title is now
        // parsed as document metadata, so the title that follows is recognized
        // even when the line carries no attribute this crate folds. An
        // unrecognized attribute (here `foo`) simply contributes no document
        // metadata rather than terminating the header.
        let doc = Parser::default().parse("[foo=bar]\n= A Header Title");
        let header = doc.header();

        assert_eq!(header.title(), Some("A Header Title"));
        assert_eq!(header.subtitle(), None);
        assert_eq!(doc.attribute_value("foo"), InterpretedValue::Unset);
    }

    #[test]
    fn reftext_block_attribute_above_title() {
        // A `[reftext="…"]` block attribute above the title recovers the title
        // (previously lost) and folds the value into the document's `reftext`
        // attribute, matching the `:reftext:` header attribute.
        let doc =
            Parser::default().parse("[reftext=\"Links and Stuff\"]\n= Links & Stuff\n\nBody.");
        let header = doc.header();

        assert_eq!(header.title(), Some("Links &amp; Stuff"));
        assert_eq!(
            doc.attribute_value("reftext"),
            InterpretedValue::Value("Links and Stuff")
        );
        assert_eq!(rendered_paragraphs(&doc), vec!["Body."]);
    }

    #[test]
    fn id_block_attribute_above_title() {
        // The `[#id]` shorthand above the title assigns the document ID and
        // still recovers the title.
        let doc = Parser::default().parse("[#docid]\n= Document Title\n\nBody.");
        let header = doc.header();

        assert_eq!(header.title(), Some("Document Title"));
        assert_eq!(header.id(), Some("docid"));
        assert_eq!(doc.id(), Some("docid"));

        // The longhand `[id=…]` form is equivalent.
        let doc = Parser::default().parse("[id=docid]\n= Document Title");
        assert_eq!(doc.header().id(), Some("docid"));
    }

    #[test]
    fn bracket_anchor_above_title() {
        // A `[[id]]` block anchor above the title assigns the document ID and
        // recovers the title, exactly as the `[#id]` shorthand does.
        let doc = Parser::default().parse("[[idname]]\n= Document Title\n\ncontent");
        let header = doc.header();

        assert_eq!(header.title(), Some("Document Title"));
        assert_eq!(header.id(), Some("idname"));
        assert_eq!(doc.id(), Some("idname"));
        assert_eq!(rendered_paragraphs(&doc), vec!["content"]);

        // The `[[id,reftext]]` form additionally folds its reference text into
        // the document's `reftext` attribute, resolving attribute references
        // the way a section/block anchor reftext does.
        let doc = Parser::default()
            .parse(":product: Widgets\n[[guide,{product} Guide]]\n= User Guide\n\ncontent");
        let header = doc.header();

        assert_eq!(header.title(), Some("User Guide"));
        assert_eq!(header.id(), Some("guide"));
        assert_eq!(
            doc.attribute_value("reftext"),
            InterpretedValue::Value("Widgets Guide")
        );
    }

    #[test]
    fn bracket_anchor_above_title_requires_a_valid_name() {
        // A `[[…]]` line whose anchor name is not a valid XML name is not
        // folded as document metadata; the header terminates as it does
        // for any other unrecognized line.
        let doc = Parser::default().parse("[[bad name]]\n= Document Title\n\ncontent");
        let header = doc.header();

        assert_eq!(header.title(), None);
        assert_eq!(header.id(), None);
    }

    #[test]
    fn inline_anchor_line_above_title_is_not_metadata() {
        // A line that starts with an inline anchor and ends with `]` is
        // paragraph text, not a block attribute list, so the header has no
        // title and the line is kept (matching Asciidoctor).
        let doc = Parser::default().parse("[[a1]]x y[a]\n= Document Title\n\ncontent");
        let header = doc.header();

        assert_eq!(header.title(), None);
        assert_eq!(header.id(), None);
        assert_eq!(
            rendered_paragraphs(&doc),
            vec!["<a id=\"a1\"></a>x y[a]\n= Document Title", "content"]
        );
        assert!(doc.warnings().next().is_none());
    }

    #[test]
    fn stacked_block_attributes_above_title() {
        // Multiple block attribute lines may stack above the document title;
        // each folds into the document's metadata and the title is still
        // recovered (see #821). Here an `[#id]` line and a `[reftext="…"]` line
        // both sit above the title.
        let doc = Parser::default()
            .parse("[#docid]\n[reftext=\"Links and Stuff\"]\n= Links & Stuff\n\nBody.");
        let header = doc.header();

        assert_eq!(header.title(), Some("Links &amp; Stuff"));
        assert_eq!(header.id(), Some("docid"));
        assert_eq!(doc.id(), Some("docid"));
        assert_eq!(
            doc.attribute_value("reftext"),
            InterpretedValue::Value("Links and Stuff")
        );
        assert_eq!(rendered_paragraphs(&doc), vec!["Body."]);
    }

    /// The reference text the catalog holds for the document's own ID, which
    /// is what a cross reference to that ID shows.
    ///
    /// Each expected reference text is the link text Asciidoctor 2.0.26 gives
    /// `<<docid>>` in a document with the same header (and, where the
    /// `reftext` attribute is checked too, what its API reports for
    /// `doc.attributes['reftext']`).
    mod document_id_reference_text {
        use crate::tests::prelude::*;

        fn docid_reftext(doc: &crate::Document) -> Option<String> {
            doc.catalog().entry("docid").unwrap().reftext.clone()
        }

        #[test]
        fn reftext_attribute_takes_the_reftext_substitutions() {
            // An explicit reference text is source text: special characters,
            // quotes, and replacements are applied before it is registered.
            // The `reftext` attribute keeps the value as written.
            let doc = Parser::default()
                .parse("[#docid,reftext=\"Ref *Text* & <x>\"]\n= Doc *Title*\n\nsee <<docid>>");

            assert_eq!(
                doc.attribute_value("reftext"),
                InterpretedValue::Value("Ref *Text* & <x>")
            );

            assert_eq!(
                docid_reftext(&doc).as_deref(),
                Some("Ref <strong>Text</strong> &amp; &lt;x&gt;")
            );
        }

        #[test]
        fn block_anchor_reftext_takes_the_reftext_substitutions() {
            let doc = Parser::default()
                .parse("[[docid,Ref *Text* & <x> (C)]]\n= Doc *Title*\n\nsee <<docid>>");

            assert_eq!(
                doc.attribute_value("reftext"),
                InterpretedValue::Value("Ref *Text* & <x> (C)")
            );

            assert_eq!(
                docid_reftext(&doc).as_deref(),
                Some("Ref <strong>Text</strong> &amp; &lt;x&gt; &#169;")
            );
        }

        #[test]
        fn later_of_reftext_attribute_and_block_anchor_wins() {
            // Asciidoctor 2.0.26: each line above the title overwrites the
            // document's `reftext` in turn, and a later `[#id]` keeps it.
            for (source, id, expected) in [
                (
                    "[reftext=\"From Attribute\"]\n[[docid,From Block Anchor]]\n= Doc Title\n\nsee <<docid>>",
                    "docid",
                    "From Block Anchor",
                ),
                (
                    "[[docid,From Block Anchor]]\n[reftext=\"From Attribute\"]\n= Doc Title\n\nsee <<docid>>",
                    "docid",
                    "From Attribute",
                ),
                (
                    "[[d1,From Block Anchor]]\n[#docid]\n= Doc Title\n\nsee <<docid>>",
                    "docid",
                    "From Block Anchor",
                ),
            ] {
                let doc = Parser::default().parse(source);

                assert_eq!(
                    doc.catalog()
                        .entry(id)
                        .and_then(|entry| entry.reftext.as_deref()),
                    Some(expected),
                    "source: {source:?}"
                );
            }
        }

        #[test]
        fn reftext_attribute_entry_takes_the_reftext_substitutions() {
            // The header substitutions have already escaped the special
            // characters of an attribute entry's value. They are not escaped
            // a second time.
            let doc = Parser::default()
                .parse("[#docid]\n= Doc *Title*\n:reftext: Ref *Text* & <x>\n\nsee <<docid>>");

            assert_eq!(
                doc.attribute_value("reftext"),
                InterpretedValue::Value("Ref *Text* &amp; &lt;x&gt;")
            );

            assert_eq!(
                docid_reftext(&doc).as_deref(),
                Some("Ref <strong>Text</strong> &amp; &lt;x&gt;")
            );
        }

        #[test]
        fn reftext_attribute_entry_wins_over_block_attribute() {
            // The entry below the title replaces the value the block attribute
            // above it set, and is substituted the same way.
            let doc = Parser::default().parse(concat!(
                "[#docid,reftext=\"Block *Attr* & <a>\"]\n",
                "= Doc *Title*\n",
                ":reftext: Entry *Value* & <e>\n",
                "\n",
                "see <<docid>>",
            ));

            assert_eq!(
                docid_reftext(&doc).as_deref(),
                Some("Entry <strong>Value</strong> &amp; &lt;e&gt;")
            );
        }

        #[test]
        fn title_is_registered_as_rendered() {
            // With no explicit reference text the title names the document. It
            // is rendered already, and escaping it again would break it.
            let doc = Parser::default().parse("[#docid]\n= Doc *Title* & <x>\n\nsee <<docid>>");

            assert_eq!(
                docid_reftext(&doc).as_deref(),
                Some("Doc <strong>Title</strong> &amp; &lt;x&gt;")
            );

            // An empty `reftext` names nothing, so the title still does.
            let doc =
                Parser::default().parse("[#docid,reftext=\"\"]\n= Doc *Title*\n\nsee <<docid>>");

            assert_eq!(
                docid_reftext(&doc).as_deref(),
                Some("Doc <strong>Title</strong>")
            );
        }

        #[test]
        fn substituting_the_reftext_reports_a_missing_attribute_once() {
            // The attribute list reports the missing attribute where it is
            // written. Substituting the reference text parses the attributed
            // quote's own attribute list, which names it again at an offset
            // into the reference text; that second report is discarded.
            let doc = Parser::default()
                .with_intrinsic_attribute(
                    "attribute-missing",
                    "warn",
                    ModificationContext::Anywhere,
                )
                .parse("[#docid,reftext=\"Ref [.{missing}]#styled#\"]\n= Doc\n\nsee <<docid>>");

            assert_eq!(
                docid_reftext(&doc).as_deref(),
                Some(r#"Ref <span class="{missing}">styled</span>"#)
            );

            let warnings: Vec<_> = doc.warnings().collect();

            assert_eq!(warnings.len(), 1);

            assert_eq!(
                warnings[0].kind,
                WarningKind::SkippingReferenceToMissingAttribute {
                    name: "missing".to_string()
                }
            );

            assert_eq!(warnings[0].location.line(), 1);
        }
    }

    #[test]
    fn stacked_block_attributes_combine_roles() {
        // Roles from stacked block attribute lines all fold into the document's
        // `role` attribute (space-joined) and are surfaced through the block
        // API, alongside an ID set on a separate line.
        let doc = Parser::default().parse("[#docid]\n[.one]\n[.two]\n= Document Title");
        let header = doc.header();

        assert_eq!(header.title(), Some("Document Title"));
        assert_eq!(header.id(), Some("docid"));
        assert_eq!(
            doc.attribute_value("role"),
            InterpretedValue::Value("one two")
        );
        assert_eq!(header.roles(), vec!["one", "two"]);
    }

    #[test]
    fn a_named_role_above_the_title_replaces_the_roles_above_it() {
        // Expected values are Asciidoctor 2.0.26's `role` attribute.
        for (source, role, roles) in [
            ("[.a]\n[role=b]\n= T", "b", vec!["b"]),
            ("[role=b]\n[.a]\n= T", "b a", vec!["b", "a"]),
            ("[role=b]\n[role=c]\n= T", "c", vec!["c"]),
            ("[.a.b]\n[role=c]\n\n[.d]\n= T", "c d", vec!["c", "d"]),
            ("[.a]\n[role=\"b c\"]\n= T", "b c", vec!["b", "c"]),
            // Within one line, the shorthand roles follow the named one.
            ("[.a,role=b]\n= T", "b a", vec!["b", "a"]),
            ("[.a]\n[.b,role=c]\n= T", "c b", vec!["c", "b"]),
            // An empty one leaves no role.
            ("[.a]\n[role=]\n= T", "", vec![]),
            ("[role=]\n= T", "", vec![]),
        ] {
            let doc = Parser::default().parse(source);

            assert_eq!(doc.header().title(), Some("T"), "{source}");
            assert_eq!(
                doc.attribute_value("role"),
                InterpretedValue::Value(role),
                "{source}"
            );
            assert_eq!(doc.header().roles(), roles, "{source}");
            assert_eq!(doc.roles(), roles, "{source}");
        }
    }

    #[test]
    fn stacked_block_attributes_require_a_following_title() {
        // Stacked block attribute lines are only folded when a document title
        // eventually follows. Without one, the run is left for the block parser
        // and no title is recognized.
        let doc = Parser::default().parse("[#docid]\n[reftext=\"Stuff\"]\n\nBody.");
        let header = doc.header();

        assert_eq!(header.title(), None);
        assert_eq!(header.id(), None);
        assert_eq!(doc.attribute_value("reftext"), InterpretedValue::Unset);
    }

    #[test]
    fn stacked_block_attributes_fold_a_block_anchor() {
        // A `[[anchor]]` line is a foldable metadata line like the attribute
        // lists around it, so a run mixing the two still folds and the title is
        // recognized. The ID follows last-wins semantics across the run (the
        // block anchor overrides the earlier `[#docid]`), matching Asciidoctor.
        let doc = Parser::default().parse("[#docid]\n[[anchor]]\n= Some Title");
        let header = doc.header();

        assert_eq!(header.title(), Some("Some Title"));
        assert_eq!(header.id(), Some("anchor"));
    }

    #[test]
    fn stacked_block_styles_gate_doctitle_by_effective_style() {
        // Whether a `[float]`/`[discrete]` style above a level-0 (`=`) title
        // suppresses doctitle promotion is decided by the run's *effective*
        // (merged, last-wins) block style — the same value the block parser
        // computes via `BlockAttributeLines` — not by any
        // single line in isolation.

        // A later non-discrete style overrides an earlier `float`, so the
        // effective style is not discrete: the title is still promoted rather
        // than disappearing.
        let doc = Parser::default().parse("[float]\n[normal]\n= Some Title\n\nbody");
        assert_eq!(doc.header().title(), Some("Some Title"));
        assert!(all_sections(&doc).is_empty());

        // A later `float` overrides an earlier non-discrete style, so the
        // effective style is discrete: the heading becomes a level-0 discrete
        // floating title and is not promoted to the doctitle.
        let doc = Parser::default().parse("[normal]\n[float]\n= Some Title\n\nbody");
        assert_eq!(doc.header().title(), None);

        let sec = first_section(&doc);
        assert_eq!(sec.section_type(), SectionType::Discrete);
        assert_eq!(sec.level(), 0);
        assert_eq!(sec.section_title(), "Some Title");
    }

    /// The block style of a block attribute line above the title is read
    /// after its attribute references are resolved, as Asciidoctor's
    /// `parse_block_metadata_line` reads it (`parse_attributes … sub_input:
    /// true`).
    ///
    /// Each expected value is what Asciidoctor 2.0.26 reports for the same
    /// source (`Asciidoctor.load`, then `convert`): `header?`, `doctitle`, the
    /// document's `role`, and the heading's ID and classes.
    mod block_style_from_attribute_reference {
        use crate::tests::prelude::*;

        /// Asserts that `source` has no document title, and that its first
        /// block is a level-0 discrete heading `T` with `id` and `roles`.
        #[track_caller]
        fn assert_discrete_heading(source: &str, id: &str, roles: &[&str]) {
            let doc = Parser::default().parse(source);

            assert_eq!(doc.header().title(), None, "source: {source:?}");
            assert_eq!(
                doc.attribute_value("role"),
                InterpretedValue::Unset,
                "source: {source:?}"
            );

            let sec = first_section(&doc);
            assert_eq!(
                sec.section_type(),
                SectionType::Discrete,
                "source: {source:?}"
            );
            assert_eq!(sec.level(), 0, "source: {source:?}");
            assert_eq!(sec.section_title(), "T", "source: {source:?}");
            assert_eq!(sec.id(), Some(id), "source: {source:?}");
            assert_eq!(sec.roles(), roles, "source: {source:?}");
            assert_eq!(rendered_paragraphs(&doc), ["body"], "source: {source:?}");
        }

        /// Asserts that `source` has the document title `T`, with `role` as
        /// the document's role, and no section.
        #[track_caller]
        fn assert_document_title(source: &str, role: Option<&'static str>) {
            let doc = Parser::default().parse(source);

            assert_eq!(doc.header().title(), Some("T"), "source: {source:?}");
            assert_eq!(
                doc.attribute_value("role"),
                role.map_or(InterpretedValue::Unset, InterpretedValue::Value),
                "source: {source:?}"
            );
            assert_eq!(
                doc.header().roles(),
                role.into_iter().collect::<Vec<_>>(),
                "source: {source:?}"
            );
            assert!(all_sections(&doc).is_empty(), "source: {source:?}");
            assert_eq!(rendered_paragraphs(&doc), ["body"], "source: {source:?}");
        }

        #[test]
        fn discrete_or_float_style_from_a_reference() {
            // `<h1 id="_t" class="discrete">T</h1>`, and no header.
            assert_discrete_heading(":s: discrete\n[{s}]\n= T\n\nbody", "_t", &[]);
            assert_discrete_heading(":s: float\n[{s}]\n= T\n\nbody", "_t", &[]);

            // The role, and an ID, go to the heading, not to the document:
            // `<h1 id="_t" class="discrete role">T</h1>`.
            assert_discrete_heading(":s: discrete\n[{s}.role]\n= T\n\nbody", "_t", &["role"]);
            assert_discrete_heading(":s: float\n[{s}.role]\n= T\n\nbody", "_t", &["role"]);
            assert_discrete_heading(":s: discrete\n[{s}#x.r]\n= T\n\nbody", "x", &["r"]);

            // A reference that makes up only part of the style.
            assert_discrete_heading(":s: crete\n[dis{s}]\n= T\n\nbody", "_t", &[]);

            // The style holds over a later line that has none.
            assert_discrete_heading(":s: discrete\n[{s}]\n[.r]\n= T\n\nbody", "_t", &["r"]);

            // Under `leveloffset` -1, the `==` heading is what the style
            // keeps from being the document title.
            assert_discrete_heading(
                ":leveloffset: -1\n:s: discrete\n[{s}]\n== T\n\nbody",
                "_t",
                &[],
            );
        }

        #[test]
        fn other_style_from_a_reference() {
            // A style other than `discrete`/`float` leaves the title the
            // document's, and a role goes to the document.
            assert_document_title(":s: appendix\n[{s}]\n= T\n\nbody", None);
            assert_document_title(":s: abstract\n[{s}.role]\n= T\n\nbody", Some("role"));

            // A later line's style overrides the resolved one.
            assert_document_title(":s: discrete\n[{s}]\n[abstract]\n= T\n\nbody", None);
        }

        #[test]
        fn missing_attribute_reference() {
            // Under the default `attribute-missing` (`skip`), the reference
            // stays as it is, and is no `discrete` style.
            assert_document_title("[{nope}]\n= T\n\nbody", None);
            assert_document_title("[{nope}.role]\n= T\n\nbody", Some("role"));
        }

        #[test]
        fn resolving_the_style_advances_no_counter() {
            // The look-ahead resolves `{counter:c}` on a scratch parser; the
            // header, which takes the run as document metadata, resolves it
            // once.
            let doc = Parser::default().parse("[{counter:c}.r]\n= T\n\n{c}");

            assert_eq!(doc.header().title(), Some("T"));
            assert_eq!(rendered_paragraphs(&doc), ["1"]);
        }
    }

    /// A run of block metadata lines above the title may hold blank lines,
    /// comments, comment blocks and attribute entries between its lines, as
    /// Asciidoctor's `parse_block_metadata_lines` reads them: the line after
    /// the whole run is the one that may be the document title.
    ///
    /// Each expected value is what Asciidoctor 2.0.26 reports for the same
    /// source (`Asciidoctor.load`): `doctitle`, `header?`, `id`, `roles`, the
    /// document attributes, and the blocks with their roles and titles.
    mod metadata_run_above_title {
        use crate::tests::prelude::*;

        fn warning_kinds(doc: &crate::Document) -> Vec<&WarningKind> {
            doc.warnings().map(|warning| &warning.kind).collect()
        }

        #[test]
        fn empty_attribute_list_or_anchor_above_title() {
            // Asciidoctor's patterns for a block attribute list and a block
            // anchor both accept the empty form, so the title below is the
            // document's.
            for (source, warnings) in [
                ("[]\n= T\n\nbody <<#>>", vec![]),
                ("[]\n\n// c\n= T\n\nbody <<#>>", vec![]),
                (
                    "[[]]\n= T\n\nbody <<#>>",
                    vec![&WarningKind::EmptyBlockAnchorName],
                ),
                (
                    "[]\n[[]]\n:x: 1\n= T\n\nbody <<#>>",
                    vec![&WarningKind::EmptyBlockAnchorName],
                ),
            ] {
                let doc = Parser::default().parse(source);

                assert_eq!(doc.header().title(), Some("T"), "{source}");
                assert_eq!(doc.id(), None, "{source}");
                assert_eq!(
                    rendered_paragraphs(&doc),
                    [r##"body <a href="#">T</a>"##],
                    "{source}"
                );
                assert_eq!(warning_kinds(&doc), warnings, "{source}");
            }

            // A header read this way is one for a conditional as well.
            let doc = Parser::default().parse("[]\n= T\nJane Doe\n\nifdef::author[yes]");
            assert_eq!(rendered_paragraphs(&doc), ["yes"]);

            // Without a title below, the lines are left to the block parser.
            let doc = Parser::default().parse("[]\npara");
            assert_eq!(doc.header().title(), None);
            assert_eq!(rendered_paragraphs(&doc), ["para"]);
        }

        #[test]
        fn empty_lines_combine_with_the_run_above_title() {
            // An empty attribute list changes nothing. An empty anchor takes
            // away the ID from a line above it, but not its reftext, and gives
            // way to an ID below it or in the title.
            for (source, id, reftext) in [
                ("[#a]\n[]\n= T", Some("a"), InterpretedValue::Unset),
                ("[#a]\n[[]]\n= T", None, InterpretedValue::Unset),
                ("[[]]\n[#a]\n= T", Some("a"), InterpretedValue::Unset),
                ("[#a]\n[[]]\n= T [[z]]", Some("z"), InterpretedValue::Unset),
                ("[[a,Ref]]\n[[]]\n= T", None, InterpretedValue::Value("Ref")),
                // The space after the comma is not part of the reftext.
                ("[[a, Ref]]\n= T", Some("a"), InterpretedValue::Value("Ref")),
            ] {
                let doc = Parser::default().parse(source);

                assert_eq!(doc.header().title(), Some("T"), "{source}");
                assert_eq!(doc.id(), id, "{source}");
                assert_eq!(doc.attribute_value("reftext"), reftext, "{source}");
            }
        }

        #[test]
        fn blank_line_between_metadata_and_title() {
            let doc = Parser::default().parse("[.role]\n\n= T\n\nbody");
            let header = doc.header();

            assert_eq!(header.title(), Some("T"));
            assert_eq!(doc.attribute_value("role"), InterpretedValue::Value("role"));
            assert_eq!(header.roles(), vec!["role"]);
            assert_eq!(doc.roles(), vec!["role"]);
            assert!(all_sections(&doc).is_empty());
            assert_eq!(rendered_paragraphs(&doc), ["body"]);
            assert!(warning_kinds(&doc).is_empty());

            // A block style says nothing about the document, and an anchor
            // gives it its ID, as they do directly above the title.
            let doc = Parser::default().parse("[source]\n\n= T\n\nbody");
            assert_eq!(doc.header().title(), Some("T"));
            assert_eq!(doc.header().id(), None);
            assert!(doc.header().roles().is_empty());
            assert!(all_sections(&doc).is_empty());
            assert!(warning_kinds(&doc).is_empty());

            let doc = Parser::default().parse("[[a]]\n\n= T\n\nbody");
            assert_eq!(doc.header().title(), Some("T"));
            assert_eq!(doc.header().id(), Some("a"));
            assert_eq!(doc.id(), Some("a"));
            assert!(all_sections(&doc).is_empty());
            assert!(warning_kinds(&doc).is_empty());
        }

        #[test]
        fn line_comment_between_metadata_and_title() {
            let doc = Parser::default().parse("[.r]\n// c\n= T\n\nbody");
            let header = doc.header();

            assert_eq!(header.title(), Some("T"));
            assert_eq!(doc.attribute_value("role"), InterpretedValue::Value("r"));
            assert_eq!(header.roles(), vec!["r"]);
            assert_eq!(header.comments().count(), 1);
            assert!(all_sections(&doc).is_empty());
            assert_eq!(rendered_paragraphs(&doc), ["body"]);
            assert!(warning_kinds(&doc).is_empty());
        }

        #[test]
        fn every_value_folds_across_a_blank_line() {
            // `id`, `role`, `reftext` and `separator` all reach the document;
            // the option does not.
            let doc =
                Parser::default().parse("[#d.r%o,reftext=RT,separator=::]\n\n= T:: S\n\nbody");
            let header = doc.header();

            assert_eq!(doc.doctitle(), Some("T:: S"));
            assert_eq!(header.main_title(), Some("T"));
            assert_eq!(header.subtitle(), Some("S"));
            assert_eq!(header.id(), Some("d"));
            assert_eq!(doc.attribute_value("role"), InterpretedValue::Value("r"));
            assert_eq!(
                doc.attribute_value("reftext"),
                InterpretedValue::Value("RT")
            );
            assert_eq!(
                doc.attribute_value("title-separator"),
                InterpretedValue::Value("::")
            );
            assert!(!doc.has_attribute("o-option"));
            assert!(warning_kinds(&doc).is_empty());
        }

        #[test]
        fn lines_of_every_kind_between_metadata_lines() {
            // Stacked metadata lines fold across blank lines and comments.
            let doc = Parser::default().parse("[.r]\n\n// c\n\n[#i]\n\n= T\n\nbody");
            assert_eq!(doc.header().title(), Some("T"));
            assert_eq!(doc.header().id(), Some("i"));
            assert_eq!(doc.attribute_value("role"), InterpretedValue::Value("r"));
            assert!(all_sections(&doc).is_empty());

            // A comment block, with or without blank lines around it.
            for source in [
                "[.r]\n////\nc\n////\n= T\n\nbody",
                "[.r]\n\n////\nc\n////\n\n= T\n\nbody",
            ] {
                let doc = Parser::default().parse(source);
                assert_eq!(doc.header().title(), Some("T"), "source: {source:?}");
                assert_eq!(
                    doc.attribute_value("role"),
                    InterpretedValue::Value("r"),
                    "source: {source:?}"
                );
                assert_eq!(doc.header().comments().count(), 1, "source: {source:?}");
                assert_eq!(rendered_paragraphs(&doc), ["body"], "source: {source:?}");
            }

            // An attribute entry, which is applied.
            for source in ["[.r]\n:x: 1\n= T\n\nbody", "[.r]\n\n:x: 1\n\n= T\n\nbody"] {
                let doc = Parser::default().parse(source);
                assert_eq!(doc.header().title(), Some("T"), "source: {source:?}");
                assert_eq!(
                    doc.attribute_value("role"),
                    InterpretedValue::Value("r"),
                    "source: {source:?}"
                );
                assert_eq!(
                    doc.attribute_value("x"),
                    InterpretedValue::Value("1"),
                    "source: {source:?}"
                );
                assert_eq!(rendered_paragraphs(&doc), ["body"], "source: {source:?}");
                assert!(warning_kinds(&doc).is_empty(), "source: {source:?}");
            }
        }

        #[test]
        fn leveloffset_entry_in_the_run_decides_the_title() {
            // Under `-1` a `==` heading is the document title.
            for source in [
                "[.r]\n:leveloffset: -1\n== T\n\nbody",
                "[.r]\n\n:leveloffset: -1\n\n== T\n\nbody",
            ] {
                let doc = Parser::default().parse(source);
                assert_eq!(doc.header().title(), Some("T"), "source: {source:?}");
                assert_eq!(
                    doc.attribute_value("role"),
                    InterpretedValue::Value("r"),
                    "source: {source:?}"
                );
                assert!(all_sections(&doc).is_empty(), "source: {source:?}");
                assert!(warning_kinds(&doc).is_empty(), "source: {source:?}");
            }
        }

        #[test]
        fn counter_in_an_entry_of_the_run_advances_once() {
            // The look-ahead applies the run's entries to a scratch copy of
            // the parser, so the counter is advanced by the header alone.
            let doc = Parser::default().parse("[.r]\n\n:a: {counter:c}\n\n= T\n\n{a} {counter:c}");

            assert_eq!(doc.header().title(), Some("T"));
            assert_eq!(rendered_paragraphs(&doc), ["1 2"]);
        }

        #[test]
        fn counter_in_a_metadata_line_advances_before_one_in_an_entry() {
            // The metadata line advances `c` from -1 to 0, so the entry sets
            // `leveloffset` to 1, and `= T` is a level-1 section heading. The
            // look-ahead advances `c` on its scratch copy as the header does,
            // so it finds no title, and the role is the section's.
            let doc = Parser::default()
                .parse(":c: -1\n[.r,reftext={counter:c}]\n:leveloffset: {counter:c}\n= T\n\nbody");

            assert_eq!(doc.header().title(), None);
            assert!(!doc.has_attribute("role"));
            assert!(!doc.has_attribute("reftext"));
            assert_eq!(
                doc.attribute_value("leveloffset"),
                InterpretedValue::Value("1")
            );
            assert_eq!(doc.attribute_value("c"), InterpretedValue::Value("1"));

            let section = first_section(&doc);
            assert_eq!(section.level(), 1);
            assert_eq!(section.section_title(), "T");
            assert_eq!(section.roles(), vec!["r"]);

            // Here the metadata line starts `c` at -1, so the entry sets
            // `leveloffset` to 0, and `= T` is the document title: the run's
            // metadata is the document's, the block anchor's too.
            for (source, id, role) in [
                (
                    "[.r,reftext={counter:c:-1}]\n:leveloffset: {counter:c}\n= T\n\nbody",
                    None,
                    InterpretedValue::Value("r"),
                ),
                (
                    "[[a,{counter:c:-1}]]\n:leveloffset: {counter:c}\n= T\n\nbody",
                    Some("a"),
                    InterpretedValue::Unset,
                ),
            ] {
                let doc = Parser::default().parse(source);

                assert_eq!(doc.header().title(), Some("T"), "source: {source:?}");
                assert_eq!(doc.header().id(), id, "source: {source:?}");
                assert_eq!(doc.attribute_value("role"), role, "source: {source:?}");
                assert_eq!(
                    doc.attribute_value("reftext"),
                    InterpretedValue::Value("-1"),
                    "source: {source:?}"
                );
                assert_eq!(
                    doc.attribute_value("leveloffset"),
                    InterpretedValue::Value("0"),
                    "source: {source:?}"
                );
                assert_eq!(
                    doc.attribute_value("c"),
                    InterpretedValue::Value("0"),
                    "source: {source:?}"
                );
                assert!(all_sections(&doc).is_empty(), "source: {source:?}");
                assert_eq!(rendered_paragraphs(&doc), ["body"], "source: {source:?}");
                assert!(warning_kinds(&doc).is_empty(), "source: {source:?}");
            }
        }

        #[test]
        fn metadata_is_the_documents_once_the_title_is_taken() {
            // An entry in the run gives way to the block attribute line above
            // it, which assigns its values once the title line is read.
            let doc = Parser::default().parse("[reftext=A]\n:reftext: B\n= T\n\nbody");
            assert_eq!(doc.header().title(), Some("T"));
            assert_eq!(doc.attribute_value("reftext"), InterpretedValue::Value("A"));

            let doc = Parser::default().parse("[.r]\n:role: q\n= T\n\nbody");
            assert_eq!(doc.header().title(), Some("T"));
            assert_eq!(doc.attribute_value("role"), InterpretedValue::Value("r"));
            assert_eq!(doc.header().roles(), vec!["r"]);

            let doc =
                Parser::default().parse("[separator=::]\n:title-separator: ;\n= A; B:: C\n\nbody");
            let header = doc.header();
            assert_eq!(header.main_title(), Some("A; B"));
            assert_eq!(header.subtitle(), Some("C"));
            assert_eq!(
                doc.attribute_value("title-separator"),
                InterpretedValue::Value("::")
            );

            // Nor does an entry in the run see what the line assigns.
            let doc = Parser::default().parse("[role=x]\n:y: {role}\n= T\n\nbody");
            assert_eq!(doc.header().title(), Some("T"));
            assert_eq!(doc.attribute_value("y"), InterpretedValue::Value("{role}"));
            assert_eq!(doc.attribute_value("role"), InterpretedValue::Value("x"));

            // An entry below the title replaces what the line assigned.
            let doc = Parser::default().parse("[reftext=A]\n= T\n:reftext: B\n\nbody");
            assert_eq!(doc.header().title(), Some("T"));
            assert_eq!(doc.attribute_value("reftext"), InterpretedValue::Value("B"));

            let doc = Parser::default().parse("[.r]\n= T\n:role: q\n\nbody");
            assert_eq!(doc.header().title(), Some("T"));
            assert_eq!(doc.attribute_value("role"), InterpretedValue::Value("q"));
        }

        #[test]
        fn entry_that_continues_onto_the_title_line() {
            // An entry whose value continues onto the `= T` line takes that
            // line into its value, so no title follows the run and the role
            // is the first block's.
            let doc = Parser::default().parse("[.r]\n:x: a \\\n= T\n\nbody");

            assert_eq!(doc.header().title(), None);
            assert!(!doc.has_attribute("role"));
            assert_eq!(doc.attribute_value("x"), InterpretedValue::Value("a = T"));

            let paragraph = doc.child_blocks().last().unwrap();
            assert_eq!(paragraph.rendered_content(), Some("body"));
            assert_eq!(paragraph.roles(), vec!["r"]);
        }

        #[test]
        fn line_that_starts_with_a_colon_but_is_no_entry_ends_the_run() {
            // `:not an entry` is the first line of the body, a paragraph with
            // `= T`, and the role above it is the paragraph's.
            let doc = Parser::default().parse("[.r]\n:not an entry\n= T\n\nbody");

            assert_eq!(doc.header().title(), None);
            assert!(!doc.has_attribute("role"));

            let paragraph = doc.child_blocks().next().unwrap();
            assert_eq!(paragraph.rendered_content(), Some(":not an entry\n= T"));
            assert_eq!(paragraph.roles(), vec!["r"]);
        }

        #[test]
        fn block_title_in_the_run_demotes_the_title() {
            // The document has no title, and its block metadata is not the
            // document's: the level-0 section gets the role, and the first
            // block in it the block title. This holds with no blank lines
            // too, and wherever the block title stands in the run.
            for source in [
                "[.r]\n.BT\n= T\n\nbody",
                "[.r]\n\n.BT\n\n= T\n\nbody",
                ".BT\n\n[.r]\n\n= T\n\nbody",
            ] {
                let doc = Parser::default().parse(source);

                assert_eq!(doc.header().title(), None, "source: {source:?}");
                assert!(!doc.has_attribute("role"), "source: {source:?}");
                assert!(doc.header().roles().is_empty(), "source: {source:?}");

                let section = first_section(&doc);
                assert_eq!(section.level(), 0, "source: {source:?}");
                assert_eq!(section.section_title(), "T", "source: {source:?}");
                assert_eq!(section.roles(), vec!["r"], "source: {source:?}");

                let paragraph = section.child_blocks().next().unwrap();
                assert_eq!(paragraph.title(), Some("BT"), "source: {source:?}");
                assert_eq!(paragraph.rendered_content(), Some("body"));

                assert_eq!(
                    warning_kinds(&doc),
                    [&WarningKind::Level0SectionHeadingNotSupported],
                    "source: {source:?}"
                );
            }
        }

        #[test]
        fn discrete_style_in_the_run_keeps_the_title_line_a_heading() {
            let doc = Parser::default().parse("[.r]\n\n[discrete]\n\n= T\n\nbody");

            assert_eq!(doc.header().title(), None);
            assert!(!doc.has_attribute("role"));

            let heading = first_section(&doc);
            assert_eq!(heading.section_type(), SectionType::Discrete);
            assert_eq!(heading.level(), 0);
            assert_eq!(heading.section_title(), "T");
            assert_eq!(heading.roles(), vec!["r"]);
            assert_eq!(rendered_paragraphs(&doc), ["body"]);
        }

        #[test]
        fn anchor_with_an_invalid_name_ends_the_run() {
            // `[[1a]]` is not a block anchor, so it is the first line of the
            // body (a paragraph with `= T`), and the role above it is the
            // paragraph's, not the document's.
            let doc = Parser::default().parse("[.r]\n[[1a]]\n= T\n\nbody");

            assert_eq!(doc.header().title(), None);
            assert!(!doc.has_attribute("role"));
            assert!(doc.header().roles().is_empty());

            let paragraph = doc.child_blocks().next().unwrap();
            assert_eq!(paragraph.rendered_content(), Some("[[1a]]\n= T"));
            assert_eq!(paragraph.roles(), vec!["r"]);
        }

        #[test]
        fn long_run_is_read_in_one_pass() {
            // Each metadata line above the title once ran its own look-ahead
            // over the rest of the run. The look-ahead is now made once for
            // the whole run, so this takes linear time.
            let source = format!("{}= T\n\nbody", "[source]\n\n".repeat(20_000));
            let doc = Parser::default().parse(&source);

            assert_eq!(doc.header().title(), Some("T"));
            assert_eq!(rendered_paragraphs(&doc), ["body"]);
        }
    }

    #[test]
    fn rejected_metadata_run_does_not_fire_counter() {
        // A block attribute line above the title is only parsed as document
        // metadata once a title is confirmed to follow it (via
        // `LeadingRun::scan`, which scans structurally and
        // never parses an attribute list). Here no title follows, so the
        // lookahead fails and the `[reftext=…]` line's attribute list is never
        // parsed during header parsing — its embedded `{counter:item}` must not
        // fire at header time.
        //
        // The `reftext` line advances the counter exactly once when the block
        // parser reaches it (yielding 1), so the following `{counter:item}`
        // reference renders 2 — not 3, which is what a leaked header-time
        // evaluation would produce.
        let doc =
            Parser::default().parse("[reftext=\"See {counter:item}\"]\nBody.\n\n{counter:item}");

        assert_eq!(doc.header().title(), None);
        assert_eq!(rendered_paragraphs(&doc), vec!["Body.", "2"]);
    }

    #[test]
    fn role_block_attribute_above_title() {
        // A `[role=…]` block attribute above the title folds into the
        // document's `role` attribute; multiple roles are space-joined.
        // The same role(s) are surfaced through the block API, so
        // `Header::roles()` and `Document::roles()` agree with the
        // document attribute (see #820).
        let doc = Parser::default().parse("[role=special]\n= Document Title\n\nBody.");
        let header = doc.header();

        assert_eq!(header.title(), Some("Document Title"));
        assert_eq!(
            doc.attribute_value("role"),
            InterpretedValue::Value("special")
        );
        assert_eq!(header.roles(), vec!["special"]);
        assert_eq!(doc.roles(), vec!["special"]);

        // The dot shorthand assigns roles too, and they combine.
        let doc = Parser::default().parse("[.one.two]\n= Document Title");
        assert_eq!(
            doc.attribute_value("role"),
            InterpretedValue::Value("one two")
        );
        assert_eq!(doc.header().roles(), vec!["one", "two"]);
        assert_eq!(doc.roles(), vec!["one", "two"]);
    }

    #[test]
    fn roles_empty_without_block_attribute() {
        // With no role assigned above the title, both the block accessor and
        // the header accessor report no roles.
        let doc = Parser::default().parse("= Document Title\n\nBody.");

        assert!(doc.header().roles().is_empty());
        assert!(doc.roles().is_empty());
    }

    #[test]
    fn options_block_attribute_above_title() {
        // Options on a block attribute line above the title assign nothing to
        // the document: Asciidoctor 2.0.26 folds only its `id`, `role`,
        // `reftext` and `separator` and clears the rest (`block_attrs.clear`
        // in `parse_document_header`), so no `<name>-option` attribute is set.
        let doc = Parser::default().parse("[opts=\"noheader,autowidth\"]\n= Document Title");

        assert_eq!(doc.header().title(), Some("Document Title"));
        assert!(!doc.has_attribute("noheader-option"));
        assert!(!doc.has_attribute("autowidth-option"));

        // The `%` shorthand is equivalent. In particular, `[%hardbreaks]`
        // gives the document no hard line breaks: Asciidoctor renders the
        // paragraph as `<p>a\nb</p>`.
        for source in [
            "[%hardbreaks]\n= Document Title\n\na\nb",
            "[%hardbreaks]\n\n= Document Title\n\na\nb",
        ] {
            let doc = Parser::default().parse(source);

            assert_eq!(
                doc.header().title(),
                Some("Document Title"),
                "source: {source:?}"
            );
            assert!(
                !doc.has_attribute("hardbreaks-option"),
                "source: {source:?}"
            );
            assert_eq!(rendered_paragraphs(&doc), ["a\nb"], "source: {source:?}");
        }
    }

    #[test]
    fn bracketed_line_that_is_not_a_separator_attribute_list() {
        // A `[...]` line above the title that isn't a well-formed block
        // attribute list carrying `separator` is not consumed as a separator.
        // A leading-space form is rejected, so the line terminates the header
        // exactly as any other unrecognized line would. (The empty forms, `[]`
        // and `[[]]`, are well-formed: see `metadata_run_above_title`.)
        let doc = Parser::default().parse("[ separator=::]\n= Main Title:: Subtitle");
        let header = doc.header();

        assert_eq!(header.title(), None);
        assert_eq!(header.subtitle(), None);
    }

    #[test]
    fn empty_title_separator_falls_back_to_default() {
        // An explicitly empty `title-separator` falls back to the default
        // `:{sp}` separator rather than partitioning on an empty string.
        let doc = Parser::default().parse("= Main Title: Subtitle\n:title-separator:");
        let header = doc.header();

        assert_eq!(header.main_title(), Some("Main Title"));
        assert_eq!(header.subtitle(), Some("Subtitle"));
    }

    #[test]
    fn counter_does_not_shadow_title_separator() {
        // A counter that happens to be named `title-separator` must not be
        // mistaken for the configured separator: partitioning reads the
        // document attribute directly, ignoring the counter overlay.
        // Here the title creates such a counter, but the default
        // `:{sp}` separator still applies. The title is evaluated twice, as
        // in Asciidoctor: once for the `doctitle` attribute and once for the
        // section title, so the section title shows the second value.
        let doc = Parser::default().parse("= Main Title: Subtitle {counter:title-separator}");
        let header = doc.header();

        assert_eq!(header.main_title(), Some("Main Title"));
        assert_eq!(header.subtitle(), Some("Subtitle 2"));
    }

    #[test]
    fn skips_block_comment_before_author() {
        // A `////` block comment ahead of the author line is skipped and
        // retained as a single header comment; the author line that follows it
        // is parsed normally.
        let doc = Parser::default()
            .parse("= Title\n////\nAsciidoctor\nrelease artist\n////\nRyan Waldron");
        let header = doc.header();

        let author = header.authors().first().unwrap();
        assert_eq!(author.name(), "Ryan Waldron");

        assert_eq!(header.comments().count(), 1);
        assert_eq!(
            header.comments().next().unwrap().data(),
            "////\nAsciidoctor\nrelease artist\n////"
        );
    }

    #[test]
    fn skips_block_comment_with_blank_lines() {
        // Blank lines inside a header block comment do not terminate the
        // header; the whole block is skipped and the author line is
        // still recognized.
        let doc = Parser::default().parse("= Title\n////\n\nAsciidoctor\n\n////\nRyan Waldron");
        let header = doc.header();

        assert_eq!(header.authors().first().unwrap().name(), "Ryan Waldron");
        assert_eq!(header.comments().count(), 1);
    }

    #[test]
    fn unterminated_block_comment_consumes_rest_of_header() {
        // An unterminated `////` block comment runs to the end of the input,
        // mirroring Asciidoctor; nothing after it is parsed as an author line.
        let doc = Parser::default().parse("= Title\n////\nAsciidoctor\nRyan Waldron");
        let header = doc.header();

        assert!(header.authors().is_empty());
        assert_eq!(header.comments().count(), 1);
    }

    #[test]
    fn longer_block_comment_delimiter_requires_matching_close() {
        // The closing delimiter must repeat the opening line exactly: a `////`
        // line does not close a `/////` block, so the block runs on until the
        // matching `/////` and the author line after it is recognized.
        let doc = Parser::default()
            .parse("= Title\n/////\nAsciidoctor\n////\nstill comment\n/////\nRyan Waldron");
        let header = doc.header();

        assert_eq!(header.authors().first().unwrap().name(), "Ryan Waldron");
        assert_eq!(header.comments().count(), 1);
    }

    #[test]
    fn three_slashes_is_not_a_block_comment() {
        // A line of exactly three slashes is not a block comment delimiter
        // (which requires four or more slashes), so it is not skipped: were it
        // mistaken for an unterminated block comment it would swallow the rest
        // of the header, but instead the author and revision lines before it
        // are captured as before.
        let mut parser = Parser::default();
        let _ = parser.parse("= Title\nJoe Cool\nv1.0\n///\nstuff");

        assert_eq!(
            parser.attribute_value("author"),
            InterpretedValue::Value("Joe Cool")
        );
        assert_eq!(
            parser.attribute_value("revnumber"),
            InterpretedValue::Value("1.0")
        );
    }

    #[test]
    fn block_comment_before_title_is_skipped() {
        // A comment block above the document title (a license notice, say) is
        // skipped as Asciidoctor's `parse_block_metadata_lines` skips it, so
        // the title, author line, revision line and header attribute entries
        // below it are all parsed as the header (#1670).
        let mut parser = Parser::default();
        let doc = parser.parse(
            "////\nCopyright 2026 Example Corp.\n////\n= Guide\nJane Doe <jane@example.org>\nv1.2, 2026-01-01\n:toc:\n\n== First\n\nWritten by {author}, version {revnumber}.",
        );

        let header = doc.header();
        assert_eq!(header.title(), Some("Guide"));
        assert_eq!(header.authors().first().unwrap().name(), "Jane Doe");
        assert_eq!(header.comments().count(), 1);
        assert_eq!(
            header.comments().next().unwrap().data(),
            "////\nCopyright 2026 Example Corp.\n////"
        );

        assert_eq!(
            doc.attribute_value("revnumber"),
            InterpretedValue::Value("1.2")
        );
        assert!(doc.is_attribute_set("toc"));
        assert!(doc.warnings().next().is_none());

        let blocks: Vec<_> = doc.child_blocks().collect();
        assert_eq!(blocks.len(), 1);
        assert_eq!(blocks[0].raw_context().as_ref(), "section");
    }

    #[test]
    fn block_comments_entries_and_blank_lines_before_title_are_skipped() {
        // Attribute entries, blank lines, line comments and further comment
        // blocks may sit around the leading comment block; the title below
        // them is still the document title.
        let doc = Parser::default().parse(
            ":a: b\n////\none\n////\n\n// line\n////\ntwo\n////\n:c: d\n\n= Guide\nJane Doe\n\n{a}{c}{author}",
        );

        let header = doc.header();
        assert_eq!(header.title(), Some("Guide"));
        assert_eq!(header.comments().count(), 3);
        assert_eq!(header.authors().first().unwrap().name(), "Jane Doe");

        let blocks: Vec<_> = doc.child_blocks().collect();
        assert_eq!(blocks.len(), 1);
        assert_eq!(blocks[0].rendered_content(), Some("bdJane Doe"));
    }

    #[test]
    fn block_comment_before_title_with_block_metadata() {
        // A block attribute line between the comment block and the title is
        // document metadata, as it is without the comment block.
        let doc = Parser::default().parse("////\nnotice\n////\n[#doc-id]\n= Guide\n\nbody");

        assert_eq!(doc.header().title(), Some("Guide"));
        assert_eq!(doc.header().id(), Some("doc-id"));
    }

    #[test]
    fn block_comment_before_title_follows_leveloffset_entries() {
        // A `:leveloffset:` entry between the comment block and the title
        // decides whether the heading below is the document title, as it does
        // without the comment block. Under `-1` a `==` heading is the title,
        // so its author line is parsed with it, as in Asciidoctor.
        let doc = Parser::default()
            .parse("////\nnotice\n////\n:leveloffset: -1\n== Title\nJane Doe\n\nbody");

        assert_eq!(doc.header().title(), Some("Title"));
        assert_eq!(doc.header().comments().count(), 1);
        assert_eq!(doc.header().authors().first().unwrap().name(), "Jane Doe");

        // A relative offset accumulates on the one already in effect.
        let doc = Parser::default().parse(
            ":leveloffset: 1\n////\nnotice\n////\n:leveloffset: -2\n== Title\nJane Doe\n\nbody",
        );
        assert_eq!(doc.header().title(), Some("Title"));
        assert_eq!(doc.header().comments().count(), 1);

        // Under `1`, a `=` heading is not the document title, so the comment
        // block is left in the body.
        let doc = Parser::default().parse("////\nnotice\n////\n:leveloffset: 1\n= Title\n\nbody");
        assert_eq!(doc.header().title(), None);
        assert_eq!(doc.header().comments().count(), 0);

        // The look-ahead applies the entries to a scratch copy of the parser,
        // so a counter in one still advances only once.
        let doc =
            Parser::default().parse("////\nnotice\n////\n:a: {counter:c}\n= T\n\n{a} {counter:c}");
        assert_eq!(doc.header().title(), Some("T"));
        assert_eq!(
            doc.child_blocks().last().unwrap().rendered_content(),
            Some("1 2")
        );
    }

    #[test]
    fn many_block_comments_before_title_are_skipped_in_one_pass() {
        // Each comment block above the title once ran its own look-ahead over
        // every block after it, so this took quadratic time. The look-ahead
        // is now made once for the whole run.
        let source = format!(
            "{}= Title\nJane Doe\n\nbody",
            "////\nx\n////\n".repeat(20_000)
        );
        let doc = Parser::default().parse(&source);

        assert_eq!(doc.header().title(), Some("Title"));
        assert_eq!(doc.header().comments().count(), 20_000);
    }

    #[test]
    fn block_comment_without_a_following_title_stays_in_the_body() {
        // With no document title below it, a leading comment block is left
        // for the block parser, which keeps it as a body comment block.
        let doc = Parser::default().parse("////\nnotice\n////\n:a: b\n\nbody {a}");

        assert_eq!(doc.header().comments().count(), 0);

        let blocks: Vec<_> = doc.child_blocks().collect();
        assert_eq!(blocks[0].raw_context().as_ref(), "comment");
        assert_eq!(blocks.last().unwrap().rendered_content(), Some("body b"));

        // An unterminated comment block never reaches a title either.
        let doc = Parser::default().parse("////\nnotice\n= Not a title");
        assert_eq!(doc.header().title(), None);
        assert_eq!(doc.header().comments().count(), 0);
    }

    mod markdown_style_document_title {
        use crate::tests::prelude::*;

        #[test]
        fn hash_marker_is_a_document_title() {
            let mut parser = Parser::default();
            let mi =
                crate::document::Header::parse(crate::Span::new("# Just the Title"), &mut parser)
                    .unwrap_if_no_warnings();

            assert_eq!(
                mi.item,
                Header {
                    title_source: Some(Span {
                        data: "Just the Title",
                        line: 1,
                        col: 3,
                        offset: 2,
                    }),
                    title: Some("Just the Title"),
                    attributes: &[],
                    author_line: None,
                    revision_line: None,
                    comments: &[],
                    source: Span {
                        data: "# Just the Title",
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
                    col: 17,
                    offset: 16
                }
            );
        }

        #[test]
        fn sets_doctitle_attribute() {
            let doc = Parser::default().parse("# Doc Title\n\n{doctitle}");
            assert_eq!(doc.header().title(), Some("Doc Title"));
            assert_eq!(rendered_paragraphs(&doc), vec!["Doc Title"]);
        }

        #[test]
        fn strips_symmetric_close() {
            let doc = Parser::default().parse("# Doc Title #");
            assert_eq!(doc.header().title(), Some("Doc Title"));
        }

        #[test]
        fn does_not_strip_mismatched_close() {
            // The close must repeat the opening marker, so a trailing `=` after
            // a `#` title is title text.
            let doc = Parser::default().parse("# Doc Title =");
            assert_eq!(doc.header().title(), Some("Doc Title ="));
        }

        #[test]
        fn requires_whitespace_after_marker() {
            let doc = Parser::default().parse("#Doc Title");

            assert_eq!(doc.header().title(), None);
            assert_eq!(rendered_paragraphs(&doc), vec!["#Doc Title"]);
        }

        #[test]
        fn carries_the_rest_of_the_header() {
            // Everything that may follow an `=` title — attribute entries, the
            // author line, the revision line — follows a `#` title too.
            let doc = Parser::default()
                .parse("# Doc Title\n:foo: bar\nKismet R. Lee <kismet@asciidoctor.org>\nv1.0\n");
            let header = doc.header();

            assert_eq!(header.title(), Some("Doc Title"));
            assert_eq!(header.authors().first().unwrap().firstname(), "Kismet");
            assert_eq!(header.revision_line().unwrap().revnumber().unwrap(), "1.0");
        }

        #[test]
        fn partitions_subtitle() {
            let doc = Parser::default().parse("# Main Title: Subtitle");
            let header = doc.header();

            assert_eq!(header.main_title(), Some("Main Title"));
            assert_eq!(header.subtitle(), Some("Subtitle"));
        }

        #[test]
        fn separator_block_attribute_above_title() {
            // The `[separator=…]` line is only intercepted when a document
            // title follows it; a `#` title qualifies just as an
            // `=` title does.
            let doc = Parser::default().parse("[separator=::]\n# Main Title:: Subtitle");
            let header = doc.header();

            assert_eq!(header.main_title(), Some("Main Title"));
            assert_eq!(header.subtitle(), Some("Subtitle"));
        }

        #[test]
        fn markdown_title_followed_by_markdown_sections() {
            let doc = Parser::default().parse("# Doc Title\n\n## Section One\n\nblah blah\n");

            assert_eq!(doc.header().title(), Some("Doc Title"));

            let section = first_section(&doc);

            assert_eq!(section.level(), 1);
            assert_eq!(section.section_title(), "Section One");
        }
    }

    mod title_diagnostic_spans {
        use crate::{
            inlines::{InlineNode, StyleVariant},
            tests::prelude::*,
        };

        #[test]
        fn missing_attribute_in_non_ascii_document_titles_issue_1479() {
            // Regression test for issue #1479: `build_title` used to reset the
            // title span with `Span::new(source)` at byte offset 0. When a
            // document title contained non-ASCII text before an unresolved
            // attribute reference under `attribute-missing=warn`, resolving the
            // deferred warning against the full document panicked in
            // `Span::slice` whenever the shifted range landed inside a
            // multi-byte UTF-8 character, or pointed at the wrong slice.
            let cases = [
                ("= Café {version}", "version", "{version}", 1, 8, 8),
                ("= 日本語 {x}", "x", "{x}", 1, 7, 12),
                ("= Straße{x}", "x", "{x}", 1, 9, 9),
                ("# Ɍp{5}", "5", "{5}", 1, 5, 5),
                ("= Résumé for {name}", "name", "{name}", 1, 14, 15),
                ("= Café{x}", "x", "{x}", 1, 7, 7),
                ("= naïve {x}", "x", "{x}", 1, 9, 9),
                ("# Café: {subtitle}", "subtitle", "{subtitle}", 1, 9, 9),
            ];

            for (source, attr_name, expected_data, line, col, offset) in cases {
                let mut parser = Parser::default().with_intrinsic_attribute(
                    "attribute-missing",
                    "warn",
                    ModificationContext::ApiOrDocumentBody,
                );
                let doc = parser.parse(source);
                let warnings: Vec<_> = doc.warnings().collect();

                assert_eq!(warnings.len(), 1, "source: {source:?}");
                assert_eq!(
                    warnings[0].kind,
                    WarningKind::SkippingReferenceToMissingAttribute {
                        name: attr_name.to_string()
                    },
                    "source: {source:?}",
                );
                assert_eq!(
                    warnings[0].location,
                    Span {
                        data: expected_data,
                        line,
                        col,
                        offset,
                    },
                    "source: {source:?}",
                );
            }
        }

        #[test]
        fn missing_attribute_after_leading_blank_lines_comments_and_attributes() {
            let source = "\n// Café comment\n\n:attribute-missing: warn\n= Café: {subtitle}";
            let doc = Parser::default().parse(source);
            let warnings: Vec<_> = doc.warnings().collect();

            assert_eq!(warnings.len(), 1);
            assert_eq!(
                warnings[0].kind,
                WarningKind::SkippingReferenceToMissingAttribute {
                    name: "subtitle".to_string()
                },
            );
            assert_eq!(
                warnings[0].location,
                Span {
                    data: "{subtitle}",
                    line: 5,
                    col: 9,
                    offset: 53,
                },
            );
            assert_eq!(doc.header().main_title(), Some("Café"));
            assert_eq!(doc.header().subtitle(), Some("{subtitle}"));
        }

        #[test]
        fn drop_line_commits_eager_title_build_with_document_relative_span() {
            // Under `attribute-missing=drop-line`, the eager `build_title`
            // drops the line so the rendered string has no `{` and commits
            // immediately without a lazy rebuild. Its warning must still carry
            // the document-relative span of `{version}`.
            let mut parser = Parser::default().with_intrinsic_attribute(
                "attribute-missing",
                "drop-line",
                ModificationContext::ApiOrDocumentBody,
            );
            let doc = parser.parse("= Café {version}");
            let warnings: Vec<_> = doc.warnings().collect();

            assert_eq!(warnings.len(), 1);
            assert_eq!(
                warnings[0].kind,
                WarningKind::SkippingReferenceToMissingAttribute {
                    name: "version".to_string()
                },
            );
            assert_eq!(
                warnings[0].location,
                Span {
                    data: "{version}",
                    line: 1,
                    col: 8,
                    offset: 8,
                },
            );
        }

        #[test]
        fn eager_title_build_unsafe_link_warning_uses_document_relative_span() {
            let cases = [
                (
                    "= Café link:javascript:alert(1)[click]",
                    "Café link:javascript:alert(1)[click]",
                ),
                (
                    "= link:javascript:alert(1)[click] éa",
                    "link:javascript:alert(1)[click] éa",
                ),
            ];

            for (source, expected_data) in cases {
                let doc = Parser::default().parse(source);
                let warnings: Vec<_> = doc.warnings().collect();

                assert_eq!(warnings.len(), 1, "source: {source:?}");
                assert_eq!(
                    warnings[0].kind,
                    WarningKind::UnsafeLinkSchemeRejected {
                        target: "javascript:alert(1)".to_string()
                    },
                    "source: {source:?}",
                );
                assert_eq!(
                    warnings[0].location,
                    Span {
                        data: expected_data,
                        line: 1,
                        col: 3,
                        offset: 2,
                    },
                    "source: {source:?}",
                );
            }
        }

        #[test]
        fn title_inlines_carry_document_relative_spans() {
            let doc = Parser::default().parse("= Café *bold*");
            let tree = doc.header().title_inlines().unwrap();

            assert_eq!(tree.len(), 2);

            let InlineNode::Styled(styled) = &tree[1] else {
                panic!("expected a styled node, got {:?}", tree[1]);
            };

            assert_eq!(styled.variant, StyleVariant::Strong);
            assert_eq!(
                styled.location,
                Span {
                    data: "*bold*",
                    line: 1,
                    col: 8,
                    offset: 8,
                },
            );
        }
    }
}
