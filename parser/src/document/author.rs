use std::{
    iter::{once, repeat},
    sync::LazyLock,
};

use regex::Regex;

use crate::{Parser, Span, content::Content, document::InterpretedValue};

/// Represents a single author as (typically) described on the [author line].
///
/// The attributes `firstname`, `middlename`, `lastname`, and `authorinitials`
/// are automatically derived from the full value of the author string. When
/// assigned implicitly via the author line, the value includes all of the
/// characters and words prior to the semicolon (`;`), angle bracket (`<`), or
/// the end of the line. Note that when using the implicit author line, the full
/// name can have a maximum of three space-separated names. If it has more, then
/// the full name is assigned to the `firstname` attribute. You can adjoin names
/// using an underscore (`_`) character.
///
/// # Rendered versus raw values
///
/// The [`name`], [`firstname`], [`middlename`], [`lastname`], and [`email`]
/// accessors return the value that populates the corresponding document
/// attribute (`author`, `firstname`, …). As in Asciidoctor, that value has the
/// header substitution group applied — so a literal `<`, `>`, or `&` written on
/// the author line is escaped (`&lt;`, `&gt;`, `&amp;`), matching what
/// `{author}` and the rendered byline emit and what Asciidoctor's own
/// `doc.author` / `authors[0].name` return.
///
/// Each accessor has a `raw_` counterpart ([`raw_name`], [`raw_firstname`],
/// [`raw_middlename`], [`raw_lastname`], [`raw_email`]) that returns the same
/// value *before* that escaping — attribute references still resolved, but the
/// literal special characters left as they were written. This mirrors
/// Asciidoctor's internal, pre-substitution `metadata` hash and lets a consumer
/// that escapes for HTML itself do so exactly once, rather than double-escaping
/// an already-escaped value.
///
/// [author line]: https://docs.asciidoctor.org/asciidoc/latest/document/author-line/
/// [`name`]: Self::name
/// [`firstname`]: Self::firstname
/// [`middlename`]: Self::middlename
/// [`lastname`]: Self::lastname
/// [`email`]: Self::email
/// [`raw_name`]: Self::raw_name
/// [`raw_firstname`]: Self::raw_firstname
/// [`raw_middlename`]: Self::raw_middlename
/// [`raw_lastname`]: Self::raw_lastname
/// [`raw_email`]: Self::raw_email
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Author {
    name: String,
    firstname: String,
    middlename: Option<String>,
    lastname: Option<String>,
    email: Option<String>,

    // The `raw_*` fields hold the same values as their rendered counterparts
    // above, but before the header substitution group escapes any literal `<`,
    // `>`, or `&` written on the author line. Attribute references are still
    // resolved. See the type-level "Rendered versus raw values" documentation.
    raw_name: String,
    raw_firstname: String,
    raw_middlename: Option<String>,
    raw_lastname: Option<String>,
    raw_email: Option<String>,

    // The author's initials, where they are not the ones the name parts give.
    explicit_initials: Option<String>,
}

impl Author {
    /// Parse a single author from an implicit author-line `source` span,
    /// which is not blank.
    ///
    /// Preserves `source`'s document-relative offsets so any
    /// `attribute-missing` warning recorded during header substitution points
    /// at the author line rather than resetting to byte offset 0.
    pub(crate) fn parse_from_line(source: Span<'_>, parser: &Parser) -> Self {
        // Asciidoctor matches an author-line entry against its pattern as it
        // stands, so an entry with surrounding whitespace (`Jane Roe ; Bob`
        // leaves a trailing space on `Jane Roe `) does not match and falls
        // back to a single name.
        let untrimmed_len = source.len();
        let source = source.trim_surrounding_whitespace();
        let data = source.data();
        let may_match = data.len() == untrimmed_len;

        // Parse the raw input first to extract components, then apply attribute
        // substitution to individual components afterwards. Special case: If
        // the entire input is a single attribute reference, treat the
        // expanded result as a single name.
        let is_single_attribute =
            data.starts_with('{') && data.ends_with('}') && data.matches('{').count() == 1;

        if is_single_attribute {
            // Entire input is a single attribute reference: Expand and treat as
            // single name.
            let expanded_source = apply_author_subs(source, parser);

            // The raw value expands the reference without applying special
            // characters. A single reference carries no literal special
            // characters of its own, so the raw and rendered expansions differ
            // only if the referenced attribute's own value was already escaped.
            let raw_expanded = resolve_attribute_references(data, parser);

            single_name_author(
                replace_underscores_with_spaces(expanded_source),
                replace_underscores_with_spaces(raw_expanded),
            )
        } else if may_match && let Some(captures) = AUTHOR.captures(data) {
            // Raw input matches author pattern: Extract each component and
            // apply substitutions to it. The rendered components
            // escape literal special characters
            // (`apply_author_subs`); the raw components resolve
            // attribute references only, leaving those characters as written.
            let (name, firstname, middlename, lastname, email) = matched_parts(&captures, |m| {
                apply_author_subs(source.slice(m.range()), parser)
            });

            let (raw_name, raw_firstname, raw_middlename, raw_lastname, raw_email) =
                matched_parts(&captures, |m| {
                    resolve_attribute_references(m.as_str(), parser)
                });

            Self {
                name,
                firstname,
                middlename,
                lastname,
                email,
                raw_name,
                raw_firstname,
                raw_middlename,
                raw_lastname,
                raw_email,
                explicit_initials: None,
            }
        } else if data.contains('{') {
            // Input contains attributes that prevent regex match: Expand first,
            // then try parsing.
            let expanded_source = apply_author_subs(source, parser);
            let raw_expanded = resolve_attribute_references(data, parser);

            if may_match && let Some(captures) = AUTHOR.captures(&expanded_source) {
                // After expansion, it matches the pattern: Parse normally. The
                // components are already substituted, so the transform is the
                // identity here.
                let (name, firstname, middlename, lastname, email) =
                    matched_parts(&captures, |m| m.as_str().to_string());

                // The raw expansion differs from the rendered one only where a
                // literal `<`, `>` or `&` was escaped, and an escaped value
                // (`&lt;`, `&amp;`, ...) cannot match the author pattern. So a
                // rendered value that matches had nothing to escape, and the
                // raw components are the rendered ones.
                let (raw_name, raw_firstname, raw_middlename, raw_lastname, raw_email) = (
                    name.clone(),
                    firstname.clone(),
                    middlename.clone(),
                    lastname.clone(),
                    email.clone(),
                );

                Self {
                    name,
                    firstname,
                    middlename,
                    lastname,
                    email,
                    raw_name,
                    raw_firstname,
                    raw_middlename,
                    raw_lastname,
                    raw_email,
                    explicit_initials: None,
                }
            } else {
                // Even after expansion the value does not match the author
                // pattern, so it becomes a single name. The rendered value has
                // the header substitution group applied
                // (escaping any literal `<`, `>`, or `&`),
                // mirroring Asciidoctor's `apply_header_subs`; the
                // raw value expands the references without that escaping.
                single_name_author(
                    replace_underscores_with_spaces(expanded_source),
                    replace_underscores_with_spaces(raw_expanded),
                )
            }
        } else {
            // Input doesn't contain attributes and doesn't match the author
            // pattern. Asciidoctor stores the whole line as the author,
            // condensing interior whitespace. Underscores are left literal
            // here: Asciidoctor only converts underscore-joined
            // names while partitioning a *matching* line, not in
            // this fallback.
            //
            // The rendered value has the header substitution group applied, so
            // any literal `<`, `>`, or `&` is escaped — matching
            // Asciidoctor's `apply_header_subs`. The raw value
            // keeps those characters as written.
            let raw_name = condense_whitespace(data);
            let name = apply_author_special_characters(&raw_name, parser);
            single_name_author(name, raw_name)
        }
    }

    /// Parse the single author described by an `:author:` attribute entry.
    ///
    /// `raw` is the entry's value before substitution, with its line
    /// continuations joined, and `text` is the value the entry gives the
    /// attribute. When the entry is a whole-value `pass:[…]` macro, `text` is
    /// the resolved content, which is partitioned as any other attribute value
    /// is (see [`parse_attribute_text`]).
    ///
    /// Any other value goes through [`partition_entry`].
    ///
    /// [`parse_attribute_text`]: Self::parse_attribute_text
    pub(crate) fn parse_from_entry(
        raw: &str,
        text: &AuthorAttributeText,
        parser: &Parser,
    ) -> Option<Self> {
        if crate::document::is_attribute_entry_pass_macro(raw) {
            Self::parse_attribute_text(text)
        } else {
            partition_entry(text.marked.as_deref().unwrap_or(&text.value), parser)
        }
    }

    /// Parse a single author from a value that has *already* been through
    /// attribute-value substitution and now carries generated inline HTML —
    /// typically the rendered output of a `pass:[…]` macro in an `:author:`
    /// entry.
    ///
    /// This mirrors the `<`-branch of Asciidoctor's `process_authors` under
    /// `names_only`: the full rendered value — with name-joiner underscores
    /// turned to spaces — becomes the author's `name`, while the name parts are
    /// partitioned from the value with its HTML tags removed, so the formatting
    /// does not leak into `firstname`/`middlename`/`lastname`. As in
    /// Asciidoctor, no email is split off here — an email supplied through a
    /// companion `:email:` entry is attached later.
    pub(crate) fn parse_substituted_names_only(substituted: &str) -> Option<Self> {
        let substituted = substituted.trim();
        if substituted.is_empty() {
            return None;
        }

        let name = replace_underscores_with_spaces(substituted.to_string());
        let stripped = strip_xml_tags(substituted);

        let mut segments = split_whitespace_max3(&stripped);

        if segments.is_empty() {
            // The value was nothing but markup: keep the rendered value as the
            // single name.
            return Some(single_name_author(name.clone(), name));
        }

        let firstname = replace_underscores_with_spaces(segments.remove(0));
        let (middlename, lastname) = match segments.len() {
            0 => (None, None),

            1 => (
                None,
                Some(replace_underscores_with_spaces(segments.remove(0))),
            ),

            _ => (
                Some(replace_underscores_with_spaces(segments.remove(0))),
                Some(replace_underscores_with_spaces(segments.remove(0))),
            ),
        };

        // This path partitions an already-substituted value, so it applies no
        // further special-characters substitution: the raw values equal the
        // rendered ones.
        Some(Self {
            raw_name: name.clone(),
            raw_firstname: firstname.clone(),
            raw_middlename: middlename.clone(),
            raw_lastname: lastname.clone(),
            raw_email: None,
            explicit_initials: None,
            name,
            firstname,
            middlename,
            lastname,
            email: None,
        })
    }

    /// Parse the author that the value of an author attribute describes: that
    /// of `author_N`, one entry of `authors`, or that of `author`, unless an
    /// attribute entry without a `pass:[…]` macro gave it (see
    /// [`parse_from_entry`]).
    ///
    /// As in Asciidoctor's `process_authors`, the value, which has been through
    /// whatever substitutions it gets, is taken as it stands: no attribute
    /// reference in it is resolved, and an email in it is not split off.
    ///
    /// The raw parts are those of the value's marked form, which splits in the
    /// same places.
    ///
    /// [`parse_from_entry`]: Self::parse_from_entry
    pub(crate) fn parse_attribute_text(text: &AuthorAttributeText) -> Option<Self> {
        let author = Self::parse_attribute_value(&text.value)?;

        let Some(marked) = &text.marked else {
            return Some(author);
        };

        Self::parse_attribute_value(marked).map(|marked| Self {
            raw_name: unmark(&marked.name),
            raw_firstname: unmark(&marked.firstname),
            raw_middlename: marked.middlename.as_deref().map(unmark),
            raw_lastname: marked.lastname.as_deref().map(unmark),
            ..author
        })
    }

    /// Partitions `value` by the rules of
    /// [`parse_attribute_text`](Self::parse_attribute_text). The raw parts are
    /// the same as the rendered ones.
    fn parse_attribute_value(value: &str) -> Option<Self> {
        if value.contains('<') {
            Self::parse_substituted_names_only(value)
        } else {
            (!value.trim().is_empty()).then(|| partition_names_only(value, value))
        }
    }

    /// Partitions this author's (substituted) name again as a names-only
    /// value, keeping its email. See `AuthorLine::parse` for when Asciidoctor
    /// does this.
    pub(crate) fn repartitioned_names_only(&self) -> Self {
        let mut author = partition_names_only(&self.name, &self.raw_name);
        author.email.clone_from(&self.email);
        author.raw_email.clone_from(&self.raw_email);
        author
    }

    /// Partitions the author-line `entry` this author was parsed from again as
    /// a names-only value, keeping this author's email. Unlike
    /// [`repartitioned_names_only`](Self::repartitioned_names_only), the
    /// entry is substituted afresh, so an underscore that joins two names
    /// (`{fn}_Marie Jenson`) still joins them when the value is split, as it
    /// does when Asciidoctor partitions its substituted `author_N` value.
    ///
    /// As in the value of an `:author:` entry, tags that a reference brings in
    /// are kept out of the name parts (see [`partition_marked`]).
    ///
    /// Any `attribute-missing` warning was already recorded when the entry was
    /// first parsed, so one recorded here is discarded.
    ///
    /// Returns `None` for an entry that the substitution leaves with no name
    /// (`{empty}`): Asciidoctor skips a value that is empty when it
    /// partitions the `author_N` values, so the entry names no author.
    pub(crate) fn reparsed_entry_names_only(
        &self,
        entry: Span<'_>,
        parser: &Parser,
    ) -> Option<Self> {
        let marked = resolve_attribute_references(&mark_special_characters(entry.data()), parser);
        let mut author = partition_marked(&marked, parser)?;
        author.email.clone_from(&self.email);
        author.raw_email.clone_from(&self.raw_email);
        Some(author)
    }

    /// Reports whether an author-line `entry` matches the author pattern as
    /// written, before any attribute reference in it is resolved. Such an
    /// entry's name is made of name words only, so a reference in it can only
    /// be in its email.
    pub(crate) fn line_entry_matches_pattern(entry: &str) -> bool {
        AUTHOR.is_match(entry)
    }

    /// Overrides the author's email address, unless `email` is `None`.
    ///
    /// Used when an author is assembled from `author_N` document attributes,
    /// where the name and the companion `email_N` attribute are parsed
    /// separately.
    pub(crate) fn with_email(mut self, email: Option<String>) -> Self {
        if let Some(email) = email {
            // The raw form of an email that is not the author's own is only
            // known to the entry that gave it (see `read_from_attributes`).
            if self.email.as_ref() != Some(&email) {
                self.raw_email = None;
            }

            self.email = Some(email);
        }

        self
    }

    /// Returns this author as the document attributes describe the author at
    /// position `index` (from 0), which is how Asciidoctor's
    /// `Document#authors` builds its list: the first author has the unsuffixed
    /// attributes (`author`, `firstname`, …), and each other one the `_N`
    /// companions.
    ///
    /// `attribute` gives the text of an attribute, or `None` when it is unset.
    ///
    /// `header_raw` gives the unescaped form of a value, if an attribute entry
    /// or the author line gave the attribute with the given name that value.
    /// Where an attribute holds just what this author does, the author's own
    /// raw value is as good. The one that gave the attribute its value last is
    /// preferred: this author's own if `own_name_is_latest`
    /// (`own_email_is_latest` for the email). A value that comes from neither
    /// (one from the API, say) has no other form.
    pub(crate) fn read_from_attributes(
        &self,
        index: usize,
        attribute: impl Fn(&str) -> Option<String>,
        own_name_is_latest: bool,
        own_email_is_latest: bool,
        header_raw: impl Fn(&str, &str) -> Option<String>,
    ) -> Self {
        let key = |name: &str| {
            if index == 0 {
                name.to_owned()
            } else {
                format!("{name}_{}", index + 1)
            }
        };

        let raw_form = |key: &str, value: &str, own: Option<String>, own_is_latest: bool| {
            let header = header_raw(key, value);

            if own_is_latest {
                own.or(header)
            } else {
                header.or(own)
            }
        };

        let read = |name: &str, rendered: Option<&str>, raw: Option<&str>| {
            let key = key(name);
            let value = attribute(&key);

            let raw = value.as_ref().map(|value| {
                let own = raw.filter(|_| rendered == Some(value)).map(str::to_owned);
                raw_form(&key, value, own, own_name_is_latest).unwrap_or_else(|| value.clone())
            });

            (value, raw)
        };

        let (name, raw_name) = read("author", Some(&self.name), Some(&self.raw_name));

        let (firstname, raw_firstname) = read(
            "firstname",
            Some(&self.firstname),
            Some(&self.raw_firstname),
        );

        let (middlename, raw_middlename) =
            read("middlename", self.middlename(), self.raw_middlename());

        let (lastname, raw_lastname) = read("lastname", self.lastname(), self.raw_lastname());
        let (email, _) = read("email", None, None);
        let (initials, _) = read("authorinitials", None, None);

        // The first author's email can also come from `email_1`.
        let raw_email = email.as_ref().map(|email| {
            let own = self
                .raw_email
                .clone()
                .filter(|_| self.email() == Some(email));

            raw_form(&key("email"), email, own, own_email_is_latest)
                .or_else(|| header_raw("email_1", email).filter(|_| index == 0))
                .unwrap_or_else(|| email.clone())
        });

        let mut author = Self {
            name: name.unwrap_or_default(),
            firstname: firstname.unwrap_or_default(),
            middlename,
            lastname,
            email,
            raw_name: raw_name.unwrap_or_default(),
            raw_firstname: raw_firstname.unwrap_or_default(),
            raw_middlename,
            raw_lastname,
            raw_email,
            explicit_initials: None,
        };

        let initials = initials.unwrap_or_default();

        if initials != author.initials() {
            author.explicit_initials = Some(initials);
        }

        author
    }

    /// Returns the full name of the author.
    ///
    /// The name includes the entire author declaration except for email.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Returns the first, forename, or given name of the author.
    ///
    /// The first space-separated name in the value of the `author` attribute is
    /// automatically assigned to `firstname`.
    pub fn firstname(&self) -> &str {
        &self.firstname
    }

    /// Returns the middle name or initial of the author.
    ///
    /// If author contains three space-separated names, the second name is
    /// assigned to the `middlename` attribute.
    pub fn middlename(&self) -> Option<&str> {
        self.middlename.as_deref()
    }

    /// Returns the last, surname, or family name of the author.
    ///
    /// If the author name contains two or three space-separated names, the last
    /// of those names is assigned to the `lastname` attribute.
    pub fn lastname(&self) -> Option<&str> {
        self.lastname.as_deref()
    }

    /// Returns the email address or URL associated with the author.
    ///
    /// When assigned via the author line, it’s enclosed in a pair of angle
    /// brackets (`< >`). A URL can be used in place of the email address.
    pub fn email(&self) -> Option<&str> {
        self.email.as_deref()
    }

    /// Returns the full name of the author *before* the header substitution
    /// group escapes any literal special characters.
    ///
    /// This is [`name`](Self::name) with attribute references resolved but any
    /// literal `<`, `>`, or `&` written on the author line left unescaped,
    /// mirroring Asciidoctor's internal `metadata` hash. Use it when the value
    /// will be HTML-escaped downstream, so the escaping happens exactly once.
    ///
    /// The same holds for a name that an attribute entry gives (`:author:`,
    /// `:author_N:` or `:authors:`), and for a name part that one gives
    /// (`:firstname:`, `:middlename:`, `:lastname:` or their `_N` forms). An
    /// entry whose whole value is a `pass:[…]` macro chooses its own
    /// substitutions, so its value is returned as they leave it. So is a value
    /// that was set through the API.
    pub fn raw_name(&self) -> &str {
        &self.raw_name
    }

    /// Returns the first name of the author *before* the header substitution
    /// group escapes any literal special characters.
    ///
    /// See [`raw_name`](Self::raw_name) for how the raw value differs from
    /// [`firstname`](Self::firstname).
    pub fn raw_firstname(&self) -> &str {
        &self.raw_firstname
    }

    /// Returns the middle name of the author *before* the header substitution
    /// group escapes any literal special characters.
    ///
    /// See [`raw_name`](Self::raw_name) for how the raw value differs from
    /// [`middlename`](Self::middlename).
    pub fn raw_middlename(&self) -> Option<&str> {
        self.raw_middlename.as_deref()
    }

    /// Returns the last name of the author *before* the header substitution
    /// group escapes any literal special characters.
    ///
    /// See [`raw_name`](Self::raw_name) for how the raw value differs from
    /// [`lastname`](Self::lastname).
    pub fn raw_lastname(&self) -> Option<&str> {
        self.raw_lastname.as_deref()
    }

    /// Returns the email address of the author *before* the header substitution
    /// group escapes any literal special characters.
    ///
    /// See [`raw_name`](Self::raw_name) for how the raw value differs from
    /// [`email`](Self::email). The same holds for an email that an attribute
    /// entry gives (`:author:`, `:email:` or `:email_N:`). An entry whose whole
    /// value is a `pass:[…]` macro chooses its own substitutions, so its email
    /// is returned as they leave it.
    pub fn raw_email(&self) -> Option<&str> {
        self.raw_email.as_deref()
    }

    /// Returns the initials of the author.
    ///
    /// The first character of the `firstname`, `middlename`, and `lastname`
    /// attribute values are assigned to the `authorinitials` attribute. The
    /// value of the `authorinitials` attribute will consist of three characters
    /// or less depending on how many parts are in the author’s name.
    ///
    /// An explicit `:authorinitials:` entry that outranks those characters is
    /// returned in their place.
    pub fn initials(&self) -> String {
        if let Some(initials) = &self.explicit_initials {
            return initials.clone();
        }

        format!(
            "{first}{middle}{last}",
            first = first_char_or_empty_string(&self.firstname),
            middle = opt_first_char_or_empty_string(self.middlename.as_deref()),
            last = opt_first_char_or_empty_string(self.lastname.as_deref()),
        )
    }
}

/// Populates the derived author document attributes from a resolved author
/// list, mirroring Asciidoctor's `process_authors`.
///
/// The first author sets the unsuffixed keys (`author`, `firstname`,
/// `authorinitials`, …); each subsequent author sets its `_N` companions. Once
/// a second author appears, the first author is also mirrored onto its `_1`
/// companions. The `authors` attribute is rewritten to the comma-joined list of
/// resolved author names.
///
/// This intentionally overwrites an explicit `:authorinitials:` entry: the
/// derived `authorinitials` always wins for the `authors` and `author_N`
/// forms. Only a single `:author:` entry (resolved at the end of
/// [`Header::parse`](crate::document::Header), through
/// [`set_author_metadata_with`]) preserves an explicit override, exactly as
/// Asciidoctor does — its `authorinitials` deletion guard lives only in the
/// `author` branch of `parse_header_metadata`, not the `authors`/indexed
/// branches.
pub(crate) fn set_author_metadata(parser: &mut Parser, authors: &[Author]) {
    set_author_metadata_with(authors, |name, value, _raw| {
        parser.assign_past_lock(&name, InterpretedValue::Value(value.to_owned()));
    });
}

/// Like [`set_author_metadata`], but hands each attribute's name, value and raw
/// value to `set`, which decides whether and how to assign it.
pub(crate) fn set_author_metadata_with(
    authors: &[Author],
    mut set: impl FnMut(String, &str, &str),
) {
    for (idx, author) in authors.iter().enumerate() {
        set_author_keys(
            &mut set,
            author,
            if idx == 0 { None } else { Some(idx + 1) },
        );

        // The `_1` companions are only assigned once a second author is seen.
        if idx == 1
            && let Some(first) = authors.first()
        {
            set_author_keys(&mut set, first, Some(1));
        }
    }

    let joined = authors
        .iter()
        .map(Author::name)
        .collect::<Vec<_>>()
        .join(", ");

    // Nothing reads the raw form of the list.
    set("authors".to_owned(), &joined, &joined);
}

/// Sets the author attributes for a single author through `set`, either as the
/// unsuffixed keys (`index` is `None`) or the `_N` companions (`index` is
/// `Some(n)`).
fn set_author_keys(
    set: &mut impl FnMut(String, &str, &str),
    author: &Author,
    index: Option<usize>,
) {
    let key = |name: &str| match index {
        None => name.to_string(),
        Some(n) => format!("{name}_{n}"),
    };

    set(key("author"), author.name(), author.raw_name());
    set(key("firstname"), author.firstname(), author.raw_firstname());

    if let Some(middlename) = author.middlename() {
        let raw = author.raw_middlename().unwrap_or(middlename);
        set(key("middlename"), middlename, raw);
    }

    if let Some(lastname) = author.lastname() {
        let raw = author.raw_lastname().unwrap_or(lastname);
        set(key("lastname"), lastname, raw);
    }

    let initials = author.initials();
    set(key("authorinitials"), &initials, &initials);

    if let Some(email) = author.email() {
        set(key("email"), email, author.raw_email().unwrap_or(email));
    }
}

fn first_char_or_empty_string(s: &str) -> String {
    s.chars().next().map_or(String::new(), |c| c.to_string())
}

fn opt_first_char_or_empty_string(s: Option<&str>) -> String {
    s.map(first_char_or_empty_string).unwrap_or_default()
}

/// Replace underscores with spaces in a name component.
fn replace_underscores_with_spaces(name: String) -> String {
    name.replace('_', " ")
}

/// Remove HTML tags from `source`, mirroring Asciidoctor's `XmlSanitizeRx`
/// (`/<[^>]+>/`). Used to partition an author value whose substitution produced
/// inline markup (see [`Author::parse_substituted_names_only`]).
fn strip_xml_tags(source: &str) -> String {
    XML_TAG.replace_all(source, "").into_owned()
}

/// Join an author's parsed name parts with a single space.
///
/// Asciidoctor reconstructs the full name from its partitioned parts, which
/// condenses any interior whitespace that appeared between the names in the
/// source down to a single space.
fn join_name_parts(firstname: &str, middlename: Option<&str>, lastname: Option<&str>) -> String {
    let mut name = String::from(firstname);

    if let Some(middlename) = middlename {
        name.push(' ');
        name.push_str(middlename);
    }

    if let Some(lastname) = lastname {
        name.push(' ');
        name.push_str(lastname);
    }

    name
}

/// Partition a names-only author value that has no tags in it (see
/// [`Author::parse_attribute_value`]) by Asciidoctor's `names_only` rules.
///
/// The value is split on whitespace into at most three segments (Ruby's
/// `String#split(nil, 3)`, which also drops leading whitespace). The trailing
/// segment retains its interior text — so a four-plus-part name keeps its later
/// parts in `lastname` — but has repeating spaces condensed to a single space.
/// Each segment then has underscore joiners replaced with spaces.
///
/// `raw_source` is the same value *without* its special characters escaped, and
/// is partitioned independently to populate the author's `raw_*` fields (see
/// the [`Author`] documentation). For a value that has none, or whose raw form
/// is not known, the two arguments are identical.
fn partition_names_only(escaped_source: &str, raw_source: &str) -> Author {
    let escaped = partition_parts(escaped_source);
    let raw = partition_parts(raw_source);

    Author {
        name: escaped.name,
        firstname: escaped.firstname,
        middlename: escaped.middlename,
        lastname: escaped.lastname,
        email: None,
        raw_name: raw.name,
        raw_firstname: raw.firstname,
        raw_middlename: raw.middlename,
        raw_lastname: raw.lastname,
        raw_email: None,
        explicit_initials: None,
    }
}

/// Partitions the value of an `:author:` entry, whose own special characters
/// are represented by placeholders (see [`mark_special_characters`]) and whose
/// references are resolved, or returns `None` when it names no author.
///
/// Unlike Asciidoctor, an email address in angle brackets at the end of the
/// value becomes the author's email. Any other text in brackets is part of the
/// name.
fn partition_entry(marked: &str, parser: &Parser) -> Option<Author> {
    let marked = marked.trim();

    let Some(captures) = ENTRY_EMAIL.captures(marked) else {
        return partition_marked(marked, parser);
    };

    let (_, [name, email]) = captures.extract();

    partition_marked(name, parser).map(|author| Author {
        email: Some(escape_marked(email, parser)),
        raw_email: Some(unmark(email)),
        ..author
    })
}

/// Partitions a name whose own special characters are represented by
/// placeholders (see [`mark_special_characters`]) and whose references are
/// resolved, or returns `None` when it names no author.
///
/// As in Asciidoctor, the substituted value is what gets partitioned, and the
/// tags in it are kept out of the name parts (see
/// [`Author::parse_attribute_value`]). Only the value of an attribute reference
/// can bring in a tag, because a special character in the source itself is
/// escaped. The placeholders stand for such a character until the value has
/// been partitioned, so that the rendered and the raw parts come from the same
/// split.
fn partition_marked(marked: &str, parser: &Parser) -> Option<Author> {
    let parts = Author::parse_attribute_value(marked)?;
    let escaped = |part: &str| escape_marked(part, parser);

    Some(Author {
        name: escaped(&parts.name),
        firstname: escaped(&parts.firstname),
        middlename: parts.middlename.as_deref().map(escaped),
        lastname: parts.lastname.as_deref().map(escaped),
        email: None,
        raw_name: unmark(&parts.name),
        raw_firstname: unmark(&parts.firstname),
        raw_middlename: parts.middlename.as_deref().map(unmark),
        raw_lastname: parts.lastname.as_deref().map(unmark),
        raw_email: None,
        explicit_initials: None,
    })
}

/// Replaces each placeholder in `text` with the character it stands for.
fn unmark(text: &str) -> String {
    text.replace(MARKED_LT, "<")
        .replace(MARKED_GT, ">")
        .replace([MARKED_AMP, MARKED_REFERENCE], "&")
}

/// Replaces each placeholder in `text` with the escaped form of the character
/// it stands for.
fn escape_marked(text: &str, parser: &Parser) -> String {
    let [lt, gt, amp] = ["<", ">", "&"].map(|c| escape_special_characters(c, parser));

    text.replace(MARKED_LT, &lt)
        .replace(MARKED_GT, &gt)
        .replace(MARKED_AMP, &amp)
        .replace(&format!("{MARKED_REFERENCE}#"), "&#")
        .replace(MARKED_REFERENCE, &amp)
}

/// The value that an attribute entry, or the author line, gives one of the
/// author attributes (see [`is_author_attribute`]), with what is needed to tell
/// its raw form, which the attribute itself does not keep.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct AuthorAttributeText {
    /// The value given to the attribute.
    value: String,

    /// The value with each special character that is written in the entry
    /// represented by its placeholder (see [`mark_special_characters`]).
    ///
    /// `None` where the value is its own raw form: for a `pass:[…]` macro,
    /// which has only the substitutions it asks for, or an attribute that no
    /// entry set.
    marked: Option<String>,
}

impl AuthorAttributeText {
    /// Pairs the `value` of an entry with its `marked` form, if it has one (see
    /// [`Attribute::marked_author_value`]).
    ///
    /// The two come from resolving the same references twice, so the marked
    /// form is only kept if it stands for `value`. One that does not is rare: a
    /// counter that counts on from a special character is a case.
    ///
    /// [`Attribute::marked_author_value`]: crate::document::Attribute::marked_author_value
    pub(crate) fn new(value: &str, marked: Option<String>, parser: &Parser) -> Self {
        Self {
            value: value.to_owned(),
            marked: marked.filter(|marked| attribute_value_of_marked(marked, parser).0 == value),
        }
    }

    /// Pairs the `value` that the author line gives an attribute with its raw
    /// form. The name parts have been split by then, so nothing splits this
    /// text again, and the raw form needs no placeholders.
    pub(crate) fn from_author_line(value: &str, raw: &str) -> Self {
        Self {
            value: value.to_owned(),
            marked: Some(raw.to_owned()),
        }
    }

    /// The value given to the attribute.
    pub(crate) fn value(&self) -> &str {
        &self.value
    }

    /// The value before its special characters are escaped.
    pub(crate) fn raw_value(&self) -> String {
        self.marked
            .as_deref()
            .map_or_else(|| self.value.clone(), unmark)
    }

    /// Returns this text as the attribute holds it, which is cut to `len` bytes
    /// if it exceeds the `max-attribute-value-size`.
    pub(crate) fn cut_to(self, len: usize, parser: &Parser) -> Self {
        if len < self.value.len() {
            self.slices(&[(0, len)], parser).remove(0)
        } else {
            self
        }
    }

    /// Splits the value of an `authors` attribute into its entries.
    ///
    /// As in Asciidoctor, the escaped value is what is split, so the semicolon
    /// of an `&amp;` that a space follows separates two authors (`Tom & Jerry`
    /// is `Tom &amp` and `Jerry`). The raw form of the first is `Tom &`.
    ///
    /// A semicolon separates authors only when it is immediately followed by a
    /// space or the end of the value, matching Asciidoctor's
    /// `AuthorDelimiterRx` (`/;(?: |$)/`). Blank entries are left in place;
    /// [`Author::parse_attribute_text`] trims each entry and discards the empty
    /// ones.
    pub(crate) fn split_authors(&self, parser: &Parser) -> Vec<Self> {
        let bytes = self.value.as_bytes();
        let mut ranges = vec![];
        let mut start = 0;

        for (index, _) in self.value.match_indices(';') {
            if matches!(bytes.get(index + 1), None | Some(b' ')) {
                ranges.push((start, index));
                start = index + 1;
            }
        }

        ranges.push((start, self.value.len()));
        self.slices(&ranges, parser)
    }

    /// Returns the parts of this text at the given `ranges` of its value, each
    /// with its start and its end.
    fn slices(&self, ranges: &[(usize, usize)], parser: &Parser) -> Vec<Self> {
        let marked = self.marked.as_deref().map(|marked| {
            let (_, offsets) = attribute_value_of_marked(marked, parser);
            (marked, offsets)
        });

        ranges
            .iter()
            .map(|&(start, end)| Self {
                value: self.value[start..end].to_owned(),
                marked: marked.as_ref().map(|(marked, offsets)| {
                    let offset = |index| offsets.get(index).copied().unwrap_or(marked.len());
                    marked[offset(start)..offset(end)].to_owned()
                }),
            })
            .collect()
    }
}

/// An attribute's value that nothing in the header gave it.
impl From<String> for AuthorAttributeText {
    fn from(value: String) -> Self {
        Self {
            value,
            marked: None,
        }
    }
}

/// Returns the attribute value that the text `marked` stands for: unlike an
/// author's name (see [`escape_marked`]), it has every special character
/// escaped, that of a character reference included.
///
/// For each byte of the value, and for its end, the second item gives the
/// position in `marked` that the byte comes from. Within an escaped character,
/// that is the position after its placeholder.
fn attribute_value_of_marked(marked: &str, parser: &Parser) -> (String, Vec<usize>) {
    let [lt, gt, amp] = ["<", ">", "&"].map(|c| escape_special_characters(c, parser));
    let mut value = String::with_capacity(marked.len());
    let mut offsets = Vec::with_capacity(marked.len() + 1);

    for (offset, c) in marked.char_indices() {
        match c {
            MARKED_LT => value.push_str(&lt),
            MARKED_GT => value.push_str(&gt),
            MARKED_AMP | MARKED_REFERENCE => value.push_str(&amp),
            _ => value.push(c),
        }

        let added = value.len() - offsets.len();
        offsets.extend(
            once(offset)
                .chain(repeat(offset + c.len_utf8()))
                .take(added),
        );
    }

    offsets.push(marked.len());
    (value, offsets)
}

/// Whether `name`, the name an attribute is stored under, is that of an
/// attribute that describes an author: `author`, `authors`, `firstname`,
/// `middlename`, `lastname` or `email`, or a companion such as `author_2`.
pub(crate) fn is_author_attribute(name: &str) -> bool {
    let base = name
        .rsplit_once('_')
        .filter(|(_, index)| index.bytes().all(|b| b.is_ascii_digit()))
        .map_or(name, |(base, _)| base);

    matches!(
        base,
        "author" | "authors" | "firstname" | "middlename" | "lastname" | "email"
    )
}

/// The placeholders that stand for a `<`, `>` or `&` written in an attribute
/// entry or on the author line (see [`partition_marked`]). They are Unicode
/// noncharacters, which are reserved for internal use. One that does occur in a
/// document is treated as the character it stands for, so it is escaped as
/// well.
///
/// The `&` of a numeric character reference has its own placeholder: it is
/// escaped in the value of an attribute, but not in an author's name.
const MARKED_LT: char = '\u{fdd0}';
const MARKED_GT: char = '\u{fdd1}';
const MARKED_AMP: char = '\u{fdd2}';
const MARKED_REFERENCE: char = '\u{fdd3}';

/// Replaces each special character in `source` with its placeholder.
pub(crate) fn mark_special_characters(source: &str) -> String {
    NUMERIC_CHARACTER_REFERENCE
        .replace_all(source, |captures: &regex::Captures<'_>| {
            captures[0].replacen('&', MARKED_REFERENCE.encode_utf8(&mut [0; 4]), 1)
        })
        .replace('<', MARKED_LT.encode_utf8(&mut [0; 4]))
        .replace('>', MARKED_GT.encode_utf8(&mut [0; 4]))
        .replace('&', MARKED_AMP.encode_utf8(&mut [0; 4]))
}

/// The four partitioned strings produced from a single names-only author value.
struct NameParts {
    name: String,
    firstname: String,
    middlename: Option<String>,
    lastname: Option<String>,
}

/// Partition a single names-only author value into its parts, following the
/// rules described on [`partition_names_only`].
fn partition_parts(source: &str) -> NameParts {
    let mut segments = split_whitespace_max3(source.trim());

    let firstname = replace_underscores_with_spaces(segments.remove(0));
    let (middlename, lastname) = match segments.len() {
        0 => (None, None),
        1 => (
            None,
            Some(replace_underscores_with_spaces(segments.remove(0))),
        ),
        _ => (
            Some(replace_underscores_with_spaces(segments.remove(0))),
            Some(replace_underscores_with_spaces(segments.remove(0))),
        ),
    };

    let name = join_name_parts(&firstname, middlename.as_deref(), lastname.as_deref());

    NameParts {
        name,
        firstname,
        middlename,
        lastname,
    }
}

/// Extract the author components from a successful [`AUTHOR`] match, applying
/// `transform` to each captured fragment.
///
/// The rendered components pass `apply_author_subs` (special characters, then
/// attribute references); the raw components pass
/// [`resolve_attribute_references`] (attribute references only), so the two
/// share the match's structure but differ in whether literal special characters
/// are escaped. Returns `(name, firstname, middlename, lastname, email)`,
/// promoting a lone middle name to the last name and reconstructing `name` from
/// the parts so interior whitespace is condensed to a single space (matching
/// Asciidoctor).
fn matched_parts<'a, F>(
    captures: &regex::Captures<'a>,
    transform: F,
) -> (
    String,
    String,
    Option<String>,
    Option<String>,
    Option<String>,
)
where
    F: Fn(regex::Match<'a>) -> String,
{
    // Group 1 (first name) always participates when `AUTHOR` matches.
    #[allow(clippy::unwrap_used)]
    let firstname = replace_underscores_with_spaces(transform(captures.get(1).unwrap()));

    let mut middlename = captures
        .get(2)
        .map(|m| replace_underscores_with_spaces(transform(m)));

    let mut lastname = captures
        .get(3)
        .map(|m| replace_underscores_with_spaces(transform(m)));

    let email = captures.get(4).map(transform);

    if middlename.is_some() && lastname.is_none() {
        lastname = middlename;
        middlename = None;
    }

    let name = join_name_parts(&firstname, middlename.as_deref(), lastname.as_deref());

    (name, firstname, middlename, lastname, email)
}

/// Build a single-name [`Author`] — one whose whole value is the `name` with no
/// separate first/middle/last/email parts — from its rendered and raw forms.
fn single_name_author(name: String, raw_name: String) -> Author {
    Author {
        firstname: name.clone(),
        name,
        middlename: None,
        lastname: None,
        email: None,
        raw_firstname: raw_name.clone(),
        raw_name,
        raw_middlename: None,
        raw_lastname: None,
        raw_email: None,
        explicit_initials: None,
    }
}

/// Split `source` on runs of whitespace into at most three segments, mirroring
/// Ruby's `String#split(nil, 3)`. Leading whitespace is dropped and the first
/// two whitespace runs delimit the first two segments; the remainder becomes
/// the third segment, with its repeating spaces condensed to a single space
/// (Ruby's `String#squeeze ' '`).
///
/// Only ASCII whitespace is treated as a delimiter, matching Ruby's split
/// (which does not break on non-breaking or other Unicode spaces), so a name
/// joined by such a space stays a single segment. The returned vector always
/// has at least one element because the caller has already rejected empty
/// input.
fn split_whitespace_max3(source: &str) -> Vec<String> {
    let is_ascii_ws = |c: char| c.is_ascii_whitespace();

    let mut segments: Vec<String> = Vec::with_capacity(3);
    let mut rest = source;

    for _ in 0..2 {
        rest = rest.trim_start_matches(is_ascii_ws);
        match rest.find(is_ascii_ws) {
            Some(index) => {
                segments.push(rest[..index].to_string());
                rest = &rest[index..];
            }
            None => break,
        }
    }

    rest = rest.trim_start_matches(is_ascii_ws);
    if !rest.is_empty() {
        segments.push(condense_whitespace(rest));
    }

    segments
}

/// Condense runs of spaces into a single space, mirroring Ruby's
/// `String#tr_s(' ', ' ')`, which Asciidoctor applies to an author line that
/// does not match the author pattern.
fn condense_whitespace(s: &str) -> String {
    let mut result = String::with_capacity(s.len());
    let mut prev_was_space = false;

    for c in s.chars() {
        if c == ' ' {
            if !prev_was_space {
                result.push(' ');
            }
            prev_was_space = true;
        } else {
            result.push(c);
            prev_was_space = false;
        }
    }

    result
}

/// Matches a single HTML tag, mirroring Asciidoctor's `XmlSanitizeRx`.
static XML_TAG: LazyLock<Regex> = LazyLock::new(|| {
    #[allow(clippy::unwrap_used)]
    Regex::new(r"<[^>]+>").unwrap()
});

/// Matches an implicit author line entry, mirroring Asciidoctor's
/// `AuthorInfoLineRx`: up to three names made of word characters (plus `-`,
/// `'` and `.` after the first character), then an optional `<email>`.
///
/// As a deliberate extension (issue #757), a numeric character reference such
/// as `&#174;` also counts as a name character, so `AsciiDoc&#174; WG` is a
/// two-part name. Any other `&`, `#` or `;` is not a name character: a line
/// such as `Tom & Jerry` does not match, and becomes a single first name, as
/// in Asciidoctor.
static AUTHOR: LazyLock<Regex> = LazyLock::new(|| {
    #[allow(clippy::unwrap_used)]
    Regex::new(
        r#"(?x)
            ^

            # Group 1: First name (required)
            ((?:[a-zA-Z0-9_\p{L}\p{N}]|&\#(?:[0-9]+|[xX][0-9a-fA-F]+);)(?:[a-zA-Z0-9_\p{L}\p{N}\-'.]|&\#(?:[0-9]+|[xX][0-9a-fA-F]+);)*)

            # Group 2: Middle name (optional)
            (?:\ +((?:[a-zA-Z0-9_\p{L}\p{N}]|&\#(?:[0-9]+|[xX][0-9a-fA-F]+);)(?:[a-zA-Z0-9_\p{L}\p{N}\-'.]|&\#(?:[0-9]+|[xX][0-9a-fA-F]+);)*))?

            # Group 3: Last name (optional)
            (?:\ +((?:[a-zA-Z0-9_\p{L}\p{N}]|&\#(?:[0-9]+|[xX][0-9a-fA-F]+);)(?:[a-zA-Z0-9_\p{L}\p{N}\-'.]|&\#(?:[0-9]+|[xX][0-9a-fA-F]+);)*))?

            # Group 4: Email address (optional)
            (?:\ +<([^>]+)>)?

            $
        "#,
    )
    .unwrap()
});

/// Splits the value of an `:author:` entry into its name portion (group 1) and
/// the email address in angle brackets at its end (group 2). The brackets may
/// be placeholders (see [`partition_entry`]).
///
/// Unlike the email group of [`AUTHOR`], this accepts nothing but an address:
/// one `@` with text on both sides, and no whitespace, `:` or `/`, which rules
/// out a URL and a handle such as `@jane`.
static ENTRY_EMAIL: LazyLock<Regex> = LazyLock::new(|| {
    #[allow(clippy::unwrap_used)]
    Regex::new(
        r"(?x)
            ^ (.*\S) \s+
            [<\u{fdd0}]
            ( [^\s<>\u{fdd0}\u{fdd1}@:/]+ @ [^\s<>\u{fdd0}\u{fdd1}@:/]+ )
            [>\u{fdd1}] $
        ",
    )
    .unwrap()
});

/// Apply the header substitution group to an author-line fragment: special
/// characters first, then attribute references — matching Asciidoctor's
/// `apply_header_subs` (`HEADER_SUBS = [:specialcharacters, :attributes]`).
///
/// Running special characters *before* attribute references escapes any literal
/// `<`, `>`, or `&` in the fragment while leaving the expanded value of an
/// attribute reference untouched, so an attribute whose value already contains
/// markup (or a character reference) is inserted verbatim rather than escaped a
/// second time — exactly as Asciidoctor's header subs behave. Numeric character
/// references in the literal text are preserved (see
/// [`apply_author_special_characters`]).
fn apply_author_subs(source: Span<'_>, parser: &Parser) -> String {
    use crate::{content::apply_attributes, strings::CowStr};

    let with_special_characters = apply_author_special_characters(source.data(), parser);

    let mut content = Content::from_span(source);
    content.rendered = CowStr::from(with_special_characters);

    apply_attributes(&mut content, parser);

    content.rendered().to_string()
}

/// Resolve attribute references in `source` *without* applying the special-
/// characters substitution.
///
/// This yields the raw form of an author fragment — attribute references
/// expanded, but any literal `<`, `>`, or `&` left as written — which populates
/// the [`Author`] `raw_*` fields. It is the attribute-references half of
/// [`apply_author_subs`], mirroring the value Asciidoctor keeps in its
/// internal, pre-substitution `metadata` hash.
///
/// The rendered value is always resolved from the same source first (via
/// [`apply_author_subs`]), which records any `attribute-missing` warning, so
/// this second, raw-value pass discards the warnings it would otherwise
/// duplicate.
pub(crate) fn resolve_attribute_references(source: &str, parser: &Parser) -> String {
    use crate::content::apply_attributes;

    let warnings_before = parser.substitution_warnings_len();

    let span = Span::new(source);
    let mut content = Content::from_span(span);

    apply_attributes(&mut content, parser);

    parser.truncate_substitution_warnings(warnings_before);

    content.rendered().to_string()
}

/// Apply the special-characters substitution to `source`, escaping every
/// literal `<`, `>`, and `&` — except the leading `&` of a numeric HTML
/// character reference, which is left intact so a name such as `AsciiDoc&#174;`
/// keeps its ® entity rather than degrading to `AsciiDoc&amp;#174;` (issue
/// #757).
fn apply_author_special_characters(source: &str, parser: &Parser) -> String {
    map_outside_character_references(source, |text| escape_special_characters(text, parser))
}

/// Applies `transform` to the text between the numeric character references in
/// `source`, and keeps the references as they are.
fn map_outside_character_references(source: &str, transform: impl Fn(&str) -> String) -> String {
    let mut result = String::with_capacity(source.len());
    let mut last = 0;

    for m in NUMERIC_CHARACTER_REFERENCE.find_iter(source) {
        result.push_str(&transform(&source[last..m.start()]));
        result.push_str(m.as_str());
        last = m.end();
    }

    result.push_str(&transform(&source[last..]));
    result
}

/// Run the special-characters substitution step over `source`, escaping `<`,
/// `>`, and `&`.
fn escape_special_characters(source: &str, parser: &Parser) -> String {
    use crate::content::apply_special_characters;

    if source.is_empty() {
        return String::new();
    }

    let span = Span::new(source);
    let mut content = Content::from_span(span);

    apply_special_characters(&mut content, &*parser.renderer, &parser.render_context());

    content.rendered().to_string()
}

/// Matches a numeric HTML character reference — decimal (`&#174;`) or
/// hexadecimal (`&#xAE;`). Mirrors the guard the author line uses when deciding
/// whether a semicolon separates two authors (see
/// [`AuthorLine`](crate::document::AuthorLine)); the leading `&` of such a
/// reference is preserved rather than escaped when header subs are applied.
static NUMERIC_CHARACTER_REFERENCE: LazyLock<Regex> = LazyLock::new(|| {
    #[allow(clippy::unwrap_used)]
    Regex::new(r"&#(?:[0-9]+|[xX][0-9a-fA-F]+);").unwrap()
});

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::Author;

    // The `raw_*` accessors return the author value with attribute references
    // resolved but the header substitution group's special-characters escaping
    // *not* applied — the value Asciidoctor keeps in its internal `metadata`
    // hash. The rendered accessors are unaffected and keep escaping literal
    // `<`, `>`, and `&` to match `doc.author`/`{author}`.
    mod raw_accessors {
        use crate::{Parser, document::Author};

        // Parse `src` and return its single, first author.
        fn only_author(src: &str) -> Author {
            let mut parser = Parser::default();
            let doc = parser.parse(src);
            doc.authors().first().cloned().unwrap()
        }

        #[test]
        fn plain_name_has_no_special_characters_so_raw_equals_rendered() {
            let a = only_author("= Doc\nKismet R. Lee <kismet@asciidoctor.org>\n\nbody\n");

            assert_eq!(a.name(), "Kismet R. Lee");
            assert_eq!(a.raw_name(), "Kismet R. Lee");
            assert_eq!(a.firstname(), "Kismet");
            assert_eq!(a.raw_firstname(), "Kismet");
            assert_eq!(a.middlename(), Some("R."));
            assert_eq!(a.raw_middlename(), Some("R."));
            assert_eq!(a.lastname(), Some("Lee"));
            assert_eq!(a.raw_lastname(), Some("Lee"));
            assert_eq!(a.email(), Some("kismet@asciidoctor.org"));
            assert_eq!(a.raw_email(), Some("kismet@asciidoctor.org"));
        }

        #[test]
        fn implicit_line_with_literal_angle_brackets_keeps_them_raw() {
            // A line that does not match the author pattern (here because of
            // the comma) becomes a single name. The rendered value
            // escapes the literal angle brackets — matching
            // Asciidoctor's `doc.author` — while the raw
            // value keeps them as written.
            let a = only_author(
                "= Doc\nStuart Rackham, founder of AsciiDoc <founder@asciidoc.org>\n\nbody\n",
            );

            assert_eq!(
                a.name(),
                "Stuart Rackham, founder of AsciiDoc &lt;founder@asciidoc.org&gt;"
            );

            assert_eq!(
                a.raw_name(),
                "Stuart Rackham, founder of AsciiDoc <founder@asciidoc.org>"
            );

            assert_eq!(
                a.raw_firstname(),
                "Stuart Rackham, founder of AsciiDoc <founder@asciidoc.org>"
            );
        }

        #[test]
        fn literal_ampersand_is_escaped_only_in_the_rendered_value() {
            // A downstream converter that HTML-escapes the raw name gets a
            // single level of escaping rather than the
            // double-escaped `&amp;amp;` it would
            // get from re-escaping the already-escaped rendered value.
            //
            // A bare `&` is not a name character, so the line does not match
            // the author pattern and the whole of it is the first name, as in
            // Asciidoctor.
            let a = only_author("= Doc\nBen & Jerry\n\nbody\n");

            assert_eq!(a.name(), "Ben &amp; Jerry");
            assert_eq!(a.raw_name(), "Ben & Jerry");
            assert_eq!(a.firstname(), "Ben &amp; Jerry");
            assert_eq!(a.raw_firstname(), "Ben & Jerry");
            assert_eq!(a.middlename(), None);
            assert_eq!(a.lastname(), None);
        }

        #[test]
        fn four_part_name_with_email_keeps_brackets_raw() {
            let a = only_author("= Doc\nFour Names Not Supported <doc@example.com>\n\nbody\n");

            assert_eq!(a.name(), "Four Names Not Supported &lt;doc@example.com&gt;");
            assert_eq!(a.raw_name(), "Four Names Not Supported <doc@example.com>");
        }

        #[test]
        fn attribute_reference_resolves_then_stays_a_single_raw_name() {
            // The literal `<`/`>` around the referenced email keep the expanded
            // value from matching the author pattern, so it is stored as a
            // single name. The rendered value escapes the brackets;
            // the raw value resolves the references but leaves the
            // brackets literal, and — importantly — keeps the same
            // single-name structure as the rendered value rather
            // than re-splitting into name parts.
            let src = concat!(
                ":first-name: Jane\n",
                ":last-name: Smith\n",
                ":author-email: jane@example.com\n",
                "= Doc\n",
                "{first-name} {last-name} <{author-email}>\n\n",
                "body\n",
            );

            let a = only_author(src);

            assert_eq!(a.name(), "Jane Smith &lt;jane@example.com&gt;");
            assert_eq!(a.raw_name(), "Jane Smith <jane@example.com>");
            assert_eq!(a.middlename(), None);
            assert_eq!(a.raw_middlename(), None);
            assert_eq!(a.lastname(), None);
            assert_eq!(a.raw_lastname(), None);
        }

        #[test]
        fn escaped_brackets_after_a_reference_keep_a_single_name() {
            // Escaping the literal brackets turns the expanded value into
            // `Jane Smith &lt;Third&gt;`, which does not match the author
            // pattern, so the whole value is a single name (Asciidoctor
            // gives the same `author` and `firstname`, and no `lastname`).
            let src = concat!(
                ":first-name: Jane\n",
                "= Doc\n",
                "{first-name} Smith <Third>\n\n",
                "body\n",
            );

            let a = only_author(src);

            assert_eq!(a.name(), "Jane Smith &lt;Third&gt;");
            assert_eq!(a.firstname(), "Jane Smith &lt;Third&gt;");
            assert_eq!(a.email(), None);
            assert_eq!(a.lastname(), None);

            assert_eq!(a.raw_name(), "Jane Smith <Third>");
            assert_eq!(a.raw_firstname(), "Jane Smith <Third>");
            assert_eq!(a.raw_middlename(), None);
            assert_eq!(a.raw_lastname(), None);
            assert_eq!(a.raw_email(), None);
        }

        #[test]
        fn unresolved_attribute_reference_warns_only_once() {
            // The raw pass resolves the same references as the rendered pass,
            // so an author line with an unresolved reference must
            // not record the `attribute-missing` warning twice.
            let mut parser = Parser::default();
            let doc =
                parser.parse(":attribute-missing: warn\n= Doc\nJane {undefined} Smith\n\nbody\n");

            let warnings: Vec<_> = doc.warnings().collect();
            assert_eq!(warnings.len(), 1);
            let warning = warnings.first().unwrap();
            assert_eq!(warning.location.data(), "Jane {undefined} Smith");
            assert_eq!(warning.location.line(), 3);
            assert_eq!(warning.location.col(), 1);
            assert_eq!(warning.location.byte_offset(), 31);
        }

        #[test]
        fn names_only_email_split_stays_aligned_between_raw_and_rendered() {
            // An email that comes from an attribute reference in literal
            // brackets is taken from a four-part name as it is from a shorter
            // one, in the rendered and in the raw value alike.
            let a = only_author(":mail: someone@example.com\n:author: A B C D <{mail}>\n\nbody\n");

            assert_eq!(a.name(), "A B C D");
            assert_eq!(a.raw_name(), "A B C D");
            assert_eq!(a.email(), Some("someone@example.com"));
            assert_eq!(a.raw_email(), Some("someone@example.com"));
            assert_eq!(a.lastname(), Some("C D"));
            assert_eq!(a.raw_lastname(), Some("C D"));
        }

        #[test]
        fn email_is_not_split_from_an_indexed_author_value() {
            // An email is taken neither from the value of an `author_N`
            // attribute nor from that of an `author` entry in a `pass:` macro,
            // as in Asciidoctor.
            for name in ["author", "author_1", "authors"] {
                let a = only_author(&format!(
                    "= T\n:{name}: pass:[A B C D <d@example.com>]\n\nbody\n"
                ));

                assert_eq!(a.name(), "A B C D <d@example.com>");
                assert_eq!(a.raw_name(), "A B C D <d@example.com>");
                assert_eq!(a.middlename(), Some("B"));
                assert_eq!(a.lastname(), Some("C D "));
                assert_eq!(a.email(), None);
                assert_eq!(a.raw_email(), None);
            }
        }

        #[test]
        fn names_only_email_from_an_attribute_still_splits_in_both() {
            // When the trailing `<email>` survives into the rendered expansion
            // unescaped (here from an intrinsic attribute value, so the bracket
            // is literal in *both* the rendered and raw
            // expansions), the email is split off in both — the
            // alignment fix only suppresses a raw split
            // the rendered value did not also make.
            let mut parser = Parser::default().with_intrinsic_attribute(
                "tail",
                "Jr. <boss@example.com>",
                crate::parser::ModificationContext::Anywhere,
            );

            let doc = parser.parse("= Doc\n:author: A B C {tail}\n\nbody\n");
            let a = doc.authors().first().cloned().unwrap();

            assert_eq!(a.email(), Some("boss@example.com"));
            assert_eq!(a.raw_email(), Some("boss@example.com"));
        }
    }

    // The `<`-branch of Asciidoctor's `process_authors` (`names_only`), reached
    // when an `:author:` attribute value's substitution produced inline HTML.
    // The rendered markup — with name-joiner underscores turned to spaces —
    // becomes `name`, while the name parts are partitioned from the
    // tag-stripped text so the formatting does not leak into them. No email
    // is split off.
    mod parse_substituted_names_only {
        use super::Author;

        #[test]
        fn empty_input_is_none() {
            assert!(Author::parse_substituted_names_only("").is_none());
            assert!(Author::parse_substituted_names_only("   ").is_none());
        }

        #[test]
        fn markup_with_no_text_keeps_rendered_value_as_single_name() {
            // Stripping the tags leaves nothing to partition, so the rendered
            // markup stands as the whole name and `firstname`.
            let author = Author::parse_substituted_names_only("<a href=\"x\"></a>").unwrap();
            assert_eq!(author.name(), "<a href=\"x\"></a>");
            assert_eq!(author.firstname(), "<a href=\"x\"></a>");
            assert_eq!(author.middlename(), None);
            assert_eq!(author.lastname(), None);
            assert_eq!(author.email(), None);
        }

        #[test]
        fn single_name_part() {
            let author = Author::parse_substituted_names_only("<strong>Solo</strong>").unwrap();
            assert_eq!(author.name(), "<strong>Solo</strong>");
            assert_eq!(author.firstname(), "Solo");
            assert_eq!(author.middlename(), None);
            assert_eq!(author.lastname(), None);
        }

        #[test]
        fn first_and_last_name() {
            let author = Author::parse_substituted_names_only("<em>Kismet</em> Chameleon").unwrap();
            assert_eq!(author.firstname(), "Kismet");
            assert_eq!(author.middlename(), None);
            assert_eq!(author.lastname(), Some("Chameleon"));
        }

        #[test]
        fn first_middle_and_last_name() {
            let author =
                Author::parse_substituted_names_only("<em>Kismet</em> R. Chameleon").unwrap();
            assert_eq!(author.firstname(), "Kismet");
            assert_eq!(author.middlename(), Some("R."));
            assert_eq!(author.lastname(), Some("Chameleon"));
        }

        #[test]
        fn underscores_join_name_parts_and_the_rendered_name() {
            // Underscores act as name joiners: within a part they become a
            // space, and the full `name` has them replaced too.
            let author = Author::parse_substituted_names_only("<b>Ze_Project</b> team").unwrap();
            assert_eq!(author.name(), "<b>Ze Project</b> team");
            assert_eq!(author.firstname(), "Ze Project");
            assert_eq!(author.lastname(), Some("team"));
            assert_eq!(author.email(), None);
        }
    }

    // The entry dispatcher routes a *whole-value* `pass:[…]` macro to its
    // substituted value (the resolved content) and every other value to
    // `partition_entry`, so the literal macro syntax never leaks into the
    // name parts.
    mod parse_from_entry {
        use super::Author;
        use crate::Parser;

        #[test]
        fn pass_macro_with_markup_is_partitioned_from_the_substituted_value() {
            // The raw is the macro syntax; the substituted value is its
            // rendered output, which is what gets partitioned (tags
            // stripped).
            let parser = Parser::default();
            let author = Author::parse_from_entry(
                "pass:n[https://example.org/x[Ze *team*]]",
                &String::from("<a href=\"https://example.org/x\">Ze <strong>team</strong></a>")
                    .into(),
                &parser,
            )
            .unwrap();

            assert_eq!(author.firstname(), "Ze");
            assert_eq!(author.lastname(), Some("team"));
        }

        #[test]
        fn pass_macro_resolving_to_plain_text_uses_the_substituted_value() {
            // A pass macro whose result has no markup must still be partitioned
            // from the substituted value, never the raw `pass:…[…]` syntax.
            let parser = Parser::default();
            let author = Author::parse_from_entry(
                "pass:n[Doc Writer]",
                &String::from("Doc Writer").into(),
                &parser,
            )
            .unwrap();

            assert_eq!(author.name(), "Doc Writer");
            assert_eq!(author.firstname(), "Doc");
            assert_eq!(author.lastname(), Some("Writer"));
        }

        #[test]
        fn non_pass_value_uses_raw_partitioning() {
            // A value that is not a whole-value pass macro is partitioned from
            // its text, in which special characters are still marked.
            let parser = Parser::default();
            let author =
                Author::parse_from_entry("Doc Writer", &String::from("Doc Writer").into(), &parser)
                    .unwrap();

            assert_eq!(author.firstname(), "Doc");
            assert_eq!(author.lastname(), Some("Writer"));
        }

        #[test]
        fn empty_pass_macro_yields_no_author() {
            // `pass:[]` resolves to an empty value, which describes no author.
            let parser = Parser::default();
            assert!(
                Author::parse_from_entry("pass:[]", &String::from("").into(), &parser).is_none()
            );
        }

        #[test]
        fn reference_that_resolves_to_nothing_yields_no_author() {
            // `{empty}` is not empty as written, but once its reference is
            // expanded there is no name left to partition, so the value
            // describes no author, as an empty one does.
            let parser = Parser::default();
            assert!(
                Author::parse_from_entry("{empty}", &String::from("").into(), &parser).is_none()
            );

            // The same holds when the value is more than the one reference.
            assert!(
                Author::parse_from_entry("{empty} {empty}", &String::from(" ").into(), &parser)
                    .is_none()
            );
        }
    }

    mod missing_attribute_spans {
        #![allow(clippy::panic)]

        use crate::tests::prelude::*;

        #[test]
        fn author_line_warnings_preserve_document_relative_spans() {
            let cases = [
                ("= Café\nab {x}", "x", "ab {x}", 2, 1, 8),
                ("= A\n<<< {x}", "x", "<<< {x}", 2, 1, 4),
                ("= Café\nJane <abc{x}>", "x", "abc{x}", 2, 7, 14),
                ("= Café\n{x}", "x", "{x}", 2, 1, 8),
                (
                    "= Café\nFirst Author; Second {x}",
                    "x",
                    "Second {x}",
                    2,
                    15,
                    22,
                ),
            ];

            for (source, attr_name, expected_data, line, col, offset) in cases {
                let mut parser = Parser::default().with_intrinsic_attribute(
                    "attribute-missing",
                    "warn",
                    ModificationContext::ApiOrDocumentBody,
                );
                let doc = parser.parse(source);
                let warnings: Vec<_> = doc.warnings().collect();

                let [warning] = warnings.as_slice() else {
                    panic!("expected 1 warning for {source:?}, got {warnings:?}");
                };

                assert_eq!(
                    warning.kind,
                    WarningKind::SkippingReferenceToMissingAttribute {
                        name: attr_name.to_string()
                    },
                    "source: {source:?}",
                );
                assert_eq!(
                    warning.location,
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
        fn author_attribute_entries_warn_once_at_entry_span() {
            for (source, expected_col, expected_offset) in [
                ("= Café\n:author: ab {x}", 13, 20),
                ("= Café\n:authors: ab {x}", 14, 21),
            ] {
                let mut parser = Parser::default().with_intrinsic_attribute(
                    "attribute-missing",
                    "warn",
                    ModificationContext::ApiOrDocumentBody,
                );
                let doc = parser.parse(source);
                let warnings: Vec<_> = doc.warnings().collect();

                let [warning] = warnings.as_slice() else {
                    panic!("expected 1 warning for {source:?}, got {warnings:?}");
                };

                assert_eq!(
                    warning.kind,
                    WarningKind::SkippingReferenceToMissingAttribute {
                        name: "x".to_string()
                    },
                    "source: {source:?}",
                );
                assert_eq!(
                    warning.location,
                    Span {
                        data: "{x}",
                        line: 2,
                        col: expected_col,
                        offset: expected_offset,
                    },
                    "source: {source:?}",
                );
            }
        }

        #[test]
        fn api_supplied_author_values_do_not_warn() {
            // Asciidoctor partitions an API-supplied `author` or `authors`
            // value without substituting attribute references, so a missing
            // reference in one raises no warning (verified against
            // Asciidoctor 2.0.26 with `-a authors={missing}`).
            for (name, value) in [
                ("authors", "{missing}"),
                ("authors", "Jane {missing}"),
                ("author", "{missing}"),
            ] {
                let mut parser = Parser::default().with_intrinsic_attribute(
                    name,
                    value,
                    ModificationContext::ApiOrHeader,
                );

                let doc = parser.parse("= Doc\n:attribute-missing: warn\n");
                let warnings: Vec<_> = doc.warnings().collect();

                assert!(
                    warnings.is_empty(),
                    "{name}={value:?}: expected no warnings, got {warnings:?}",
                );
            }
        }
    }
}
