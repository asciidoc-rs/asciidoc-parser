use std::sync::LazyLock;

use regex::Regex;

use crate::{
    HasSpan, Parser, Span,
    document::{Author, set_author_metadata_with},
    internal::opaque_iter::opaque_slice_iter,
};

opaque_slice_iter! {
    /// An iterator over the [`Author`]s in an [`AuthorLine`], returned by
    /// [`AuthorLine::authors`].
    pub struct Authors<'a> yielding Author;
}

/// The author line is directly after the document title line in the document
/// header. When the content on this line is structured correctly, the processor
/// assigns the content to the built-in author and email attributes.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AuthorLine<'src> {
    authors: Vec<Author>,
    source: Span<'src>,

    /// The number of authors the line counted as it was read, which is what
    /// it assigned to `authorcount` (see
    /// [`parse_with`](Self::parse_with)).
    counted: usize,

    /// Whether the first of the authors counted is one the line does not name
    /// (see [`counted_an_unnamed_author`](Self::counted_an_unnamed_author)).
    first_is_unnamed: bool,
}

impl<'src> AuthorLine<'src> {
    #[cfg(test)]
    pub(crate) fn parse(source: Span<'src>, parser: &mut Parser) -> Self {
        Self::parse_with(source, parser, |_, _, _| ())
    }

    /// Parses the author line, populating the derived author attributes that
    /// are not set yet: in Asciidoctor an author line only assigns an attribute
    /// the document does not already have (`unless doc_attrs.key? key`), so an
    /// `:author:` or `:email:` entry above the line, or a value set through the
    /// API, wins over it. `on_assigned` is called with the name, the value and
    /// the raw value of each attribute the line does assign.
    ///
    /// The line also assigns `authorcount`, whatever assigned it before: as in
    /// Asciidoctor (`parse_header_metadata`), the count is in place from here
    /// on, so the header lines below see it, and so do the line's own values,
    /// which get the header substitutions only once the line has been counted
    /// (`Jane {authorcount}` is `Jane 1`).
    pub(crate) fn parse_with(
        source: Span<'src>,
        parser: &mut Parser,
        mut on_assigned: impl FnMut(&str, &str, &str),
    ) -> Self {
        // An entry that is blank names no author.
        let raw_authors: Vec<Span<'src>> = split_authors(source)
            .into_iter()
            .filter(|raw_author| !raw_author.trim_surrounding_whitespace().is_empty())
            .collect();

        let counted = raw_authors.len();
        parser.assign_authorcount(counted);

        let mut authors: Vec<(Span<'src>, Author)> = raw_authors
            .into_iter()
            .map(|raw_author| (raw_author, Author::parse_from_line(raw_author, parser)))
            .collect();

        // With more than one author, Asciidoctor compares each indexed
        // `author_N` attribute (which has had the header substitutions
        // applied) with the unsubstituted name it parsed from the line. Where
        // the substitutions changed the name (an attribute reference, or a
        // `<`, `>` or `&` that was escaped), it takes the attribute to be an
        // explicit override and partitions it again as a names-only value. So
        // `Alice &Development; Bob` gives `Alice` a last name of
        // `&amp;Development`, although the line itself does not match the
        // author pattern.
        //
        // An attribute reference changes the name only when Asciidoctor took
        // the whole entry as the name, because the entry did not match the
        // author pattern as written. In an entry that does match, the name is
        // made of name words, so a reference can only be in the email
        // (`Ann_Marie Jenson <{mail}>`), and the name is left as it was
        // partitioned. Asciidoctor partitions the substituted entry, in
        // which a joining underscore is still in place.
        //
        // An entry that the substitutions leave with no name at all
        // (`{empty}`) names no author there, so it is left out. The line has
        // counted it by then (see `counted_an_unnamed_author`).
        let mut first_is_unnamed = false;

        if authors.len() > 1 {
            let first_entry = authors.first().map(|(raw_author, _)| *raw_author);

            authors = authors
                .into_iter()
                .filter_map(|(raw_author, author)| {
                    let author = if raw_author.contains('{')
                        && !Author::line_entry_matches_pattern(raw_author.data())
                    {
                        author.reparsed_entry_names_only(raw_author, parser)?
                    } else if author.name() != author.raw_name() {
                        author.repartitioned_names_only()
                    } else {
                        author
                    };

                    Some((raw_author, author))
                })
                .collect();

            first_is_unnamed = authors.first().map(|(raw_author, _)| *raw_author) != first_entry;
        }

        let authors: Vec<Author> = authors.into_iter().map(|(_, author)| author).collect();

        // Populate the derived author document attributes from the implicit
        // author line — the unsuffixed first-author keys (`author`,
        // `firstname`, ...), the `author_N` companions, the `_1` companions
        // (mirrored once a second author appears), and the combined,
        // comma-joined `authors` attribute — exactly as Asciidoctor's
        // `process_authors` does. Setting them here, during header parsing,
        // keeps `{author}`, `{authors}`, etc. available to later header lines.
        if !authors.is_empty() {
            set_author_metadata_with(&authors, |name, value, raw| {
                if parser.set_attribute_from_header_line(&name, value) {
                    on_assigned(&name, value, raw);
                }
            });
        }

        Self {
            authors,
            source,
            counted,
            first_is_unnamed,
        }
    }

    /// Returns `true` when the line counted an author that it does not name:
    /// an entry that the substitutions left with no name at all (as in
    /// `{empty}; Jane Doe`) is counted as the line is read, and then left out
    /// of the line's authors.
    ///
    /// The count the line assigned stands for the rest of the header, as it
    /// does in Asciidoctor. The end of the header then assigns the number of
    /// authors that the line names (see `resolve_authors` in the header
    /// parser).
    pub(crate) fn counted_an_unnamed_author(&self) -> bool {
        self.counted != self.authors.len()
    }

    /// Returns `true` when the first author the line counted is one it does not
    /// name (see [`counted_an_unnamed_author`](Self::counted_an_unnamed_author)).
    pub(crate) fn starts_with_an_unnamed_author(&self) -> bool {
        self.first_is_unnamed
    }

    /// Return an iterator over the authors in this author line.
    pub fn authors(&self) -> Authors<'_> {
        Authors::new(&self.authors)
    }
}

/// Matches a numeric HTML character reference — decimal (`&#174;`) or
/// hexadecimal (`&#xAE;`). The terminating semicolon of such a reference must
/// never be treated as an author separator.
///
/// Only numeric references are recognized here. A named reference such as
/// `&reg;` cannot be distinguished structurally from arbitrary `&word;` text
/// (the crate does not carry a table of valid entity names), so treating every
/// `&word;` as a reference would suppress genuine separators — e.g. the
/// semicolon in `Alice &Development; Bob`. Numeric references are unambiguous,
/// and they are what the implicit author line needs to guard (see issue #757).
static NUMERIC_CHARACTER_REFERENCE: LazyLock<Regex> = LazyLock::new(|| {
    #[allow(clippy::unwrap_used)]
    Regex::new(r"&#(?:[0-9]+|[xX][0-9a-fA-F]+);").unwrap()
});

/// Split the implicit author line into raw author entries.
///
/// Following Asciidoctor, a semicolon separates authors only when it is
/// immediately followed by a space or the end of the line. A semicolon that is
/// followed by any other character (as in `Joe Doe;Smith Johnson`) is part of a
/// single author's name. Blank entries — produced by a trailing separator or an
/// empty middle entry — are left in place; [`AuthorLine::parse_with`]
/// discards them before it counts the authors.
///
/// Semicolons that terminate a numeric HTML character reference (such as
/// `&#174;`) are never treated as separators, even when followed by a space, so
/// a name like `AsciiDoc&#174; WG` is not split apart.
fn split_authors(source: Span<'_>) -> Vec<Span<'_>> {
    let data = source.data();

    // Byte offsets of the semicolons that terminate a numeric character
    // reference; these are excluded from consideration as separators.
    let char_ref_terminators: Vec<usize> = NUMERIC_CHARACTER_REFERENCE
        .find_iter(data)
        .map(|m| m.end() - 1)
        .collect();

    let bytes = data.as_bytes();
    let mut authors: Vec<Span<'_>> = Vec::new();
    let mut start = 0;

    for (index, c) in data.char_indices() {
        if c != ';' || char_ref_terminators.contains(&index) {
            continue;
        }

        // A semicolon is a separator only when followed by a space or the end
        // of the line.
        let is_separator = match bytes.get(index + 1) {
            Some(next) => *next == b' ',
            None => true,
        };

        // The separator consumes the semicolon and one following space, as
        // Asciidoctor's `AuthorDelimiterRx` (`;(?: |$)`) does, so any further
        // whitespace stays on the next entry.
        if is_separator {
            authors.push(source.slice(start..index));
            start = (index + 2).min(data.len());
        }
    }

    authors.push(source.slice_from(start..));
    authors
}

impl<'src> HasSpan<'src> for AuthorLine<'src> {
    fn span(&self) -> Span<'src> {
        self.source
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use crate::{parser::ModificationContext, tests::prelude::*};

    #[test]
    fn empty_line() {
        let mut parser = Parser::default();

        let al = crate::document::AuthorLine::parse(crate::Span::new(""), &mut parser);

        assert_eq!(
            &al,
            AuthorLine {
                authors: &[],
                source: Span {
                    data: "",
                    line: 1,
                    col: 1,
                    offset: 0,
                },
            }
        );
    }

    #[test]
    fn implicit_author_name_is_always_header_substituted() {
        // The header substitution group (special characters + attribute
        // references) is applied to the implicit author-line name consistently,
        // whether or not the line contains an attribute reference. Previously
        // the name was returned raw unless it happened to carry an
        // attribute reference, which forced a downstream converter to
        // guess whether the value was already substituted.
        let author_name = |src: &str| {
            let mut parser = Parser::default();
            let doc = parser.parse(src);

            doc.header()
                .author_line()
                .unwrap()
                .authors()
                .next()
                .unwrap()
                .name()
                .to_string()
        };

        // A plain line with literal special characters: escaped, even though it
        // has no attribute reference.
        assert_eq!(author_name("= T\n<x> Blogs\n\nbody\n"), "&lt;x&gt; Blogs");

        // Special characters and an attribute reference together: the literal
        // `<x>` is escaped and `{v}` is resolved.
        assert_eq!(
            author_name(":v: RESOLVED\n= T\n(C) <x> {v} Blogs\n\nbody\n"),
            "(C) &lt;x&gt; RESOLVED Blogs"
        );

        // A plain line with no special characters is unchanged.
        assert_eq!(author_name("= T\n(C) Blogs\n\nbody\n"), "(C) Blogs");
    }

    #[test]
    fn markup_from_a_reference_stays_out_of_the_name_parts() {
        // With more than one author, Asciidoctor partitions an entry that has a
        // reference in it as it does an attribute value. The expected values
        // are Asciidoctor's, except that it has `Doe` as the middle name, and
        // an empty last name, where text in brackets ends the value.
        let author = |entry: &str| {
            let doc = Parser::default().parse(&format!(
                ":b: pass:[<b>Bo</b>]\n:org: pass:[Jane Doe <Acme Corp>]\n= T\n{entry}; Bob Roe"
            ));

            doc.authors().first().cloned().unwrap()
        };

        let a = author("Jane {b}");
        assert_eq!(a.name(), "Jane <b>Bo</b>");
        assert_eq!(a.lastname(), Some("Bo"));
        assert_eq!(a.initials(), "JB");

        let a = author("{org}");
        assert_eq!(a.name(), "Jane Doe <Acme Corp>");
        assert_eq!(a.lastname(), Some("Doe"));
        assert_eq!(a.email(), None);

        // The brackets written in the entry itself are escaped text.
        let a = author("{b} <x>");
        assert_eq!(a.name(), "<b>Bo</b> &lt;x&gt;");
        assert_eq!(a.raw_name(), "<b>Bo</b> <x>");
        assert_eq!(a.firstname(), "Bo");
        assert_eq!(a.lastname(), Some("&lt;x&gt;"));
        assert_eq!(a.raw_lastname(), Some("<x>"));
    }

    #[test]
    fn attr_reference_value_is_inserted_verbatim() {
        // The header substitution group runs special characters *before*
        // attribute references (Asciidoctor's `HEADER_SUBS =
        // [:specialcharacters, :attributes]`), so an attribute
        // reference's value is inserted verbatim rather than being
        // escaped a second time. Here the literal text carries
        // no special characters, so the resolved value's `<`, `>`, and `&` are
        // left as they are.
        let mut parser = Parser::default().with_intrinsic_attribute(
            "weird-content",
            "Complex <weird> & stuff",
            ModificationContext::Anywhere,
        );

        let al = crate::document::AuthorLine::parse(
            crate::Span::new("Some {weird-content} pattern"),
            &mut parser,
        );

        assert_eq!(
            al,
            AuthorLine {
                authors: &[Author {
                    name: "Some Complex <weird> & stuff pattern",
                    firstname: "Some Complex <weird> & stuff pattern",
                    middlename: None,
                    lastname: None,
                    email: None,
                },],
                source: Span {
                    data: "Some {weird-content} pattern",
                    line: 1,
                    col: 1,
                    offset: 0,
                },
            }
        );
    }

    #[test]
    fn empty_author() {
        let mut parser = Parser::default();

        let al = crate::document::AuthorLine::parse(
            crate::Span::new("Author One; ; Author Three"),
            &mut parser,
        );

        assert_eq!(
            al,
            AuthorLine {
                authors: &[
                    Author {
                        name: "Author One",
                        firstname: "Author",
                        middlename: None,
                        lastname: Some("One",),
                        email: None,
                    },
                    Author {
                        name: "Author Three",
                        firstname: "Author",
                        middlename: None,
                        lastname: Some("Three",),
                        email: None,
                    },
                ],
                source: Span {
                    data: "Author One; ; Author Three",
                    line: 1,
                    col: 1,
                    offset: 0,
                },
            }
        );
    }

    #[test]
    fn one_simple_author() {
        let mut parser = Parser::default();

        let al = crate::document::AuthorLine::parse(
            crate::Span::new("Kismet R. Lee <kismet@asciidoctor.org>"),
            &mut parser,
        );

        assert_eq!(
            &al,
            AuthorLine {
                authors: &[Author {
                    name: "Kismet R. Lee",
                    firstname: "Kismet",
                    middlename: Some("R.",),
                    lastname: Some("Lee",),
                    email: Some("kismet@asciidoctor.org",),
                },],
                source: Span {
                    data: "Kismet R. Lee <kismet@asciidoctor.org>",
                    line: 1,
                    col: 1,
                    offset: 0,
                },
            }
        );
    }

    #[test]
    fn author_without_middle_name() {
        let mut parser = Parser::default();

        let al = crate::document::AuthorLine::parse(
            crate::Span::new("Doc Writer <doc@example.com>"),
            &mut parser,
        );

        assert_eq!(
            al,
            AuthorLine {
                authors: &[Author {
                    name: "Doc Writer",
                    firstname: "Doc",
                    middlename: None,
                    lastname: Some("Writer",),
                    email: Some("doc@example.com",),
                },],
                source: Span {
                    data: "Doc Writer <doc@example.com>",
                    line: 1,
                    col: 1,
                    offset: 0,
                },
            }
        );
    }

    #[test]
    fn too_many_names() {
        let mut parser = Parser::default();

        let al = crate::document::AuthorLine::parse(
            crate::Span::new("Four Names Not Supported <doc@example.com>"),
            &mut parser,
        );

        assert_eq!(
            al,
            AuthorLine {
                authors: &[Author {
                    // A line with four or more names doesn't match the author
                    // pattern, so the whole line becomes the name — with the
                    // header substitution group applied, escaping the literal
                    // angle brackets.
                    name: "Four Names Not Supported &lt;doc@example.com&gt;",
                    firstname: "Four Names Not Supported &lt;doc@example.com&gt;",
                    middlename: None,
                    lastname: None,
                    email: None,
                },],
                source: Span {
                    data: "Four Names Not Supported <doc@example.com>",
                    line: 1,
                    col: 1,
                    offset: 0,
                },
            }
        );
    }

    #[test]
    fn fallback_condenses_whitespace_and_keeps_underscores_literal() {
        // A line that does not match the author pattern (here because of the
        // comma) is stored verbatim as the author with runs of spaces
        // condensed. Unlike the matching path, underscores are left
        // literal rather than replaced with spaces (matching
        // Asciidoctor's `tr_s ' ', ' '` fallback).
        let mut parser = Parser::default();

        let al =
            crate::document::AuthorLine::parse(crate::Span::new("Jane_    Q, Doe"), &mut parser);

        assert_eq!(
            al,
            AuthorLine {
                authors: &[Author {
                    name: "Jane_ Q, Doe",
                    firstname: "Jane_ Q, Doe",
                    middlename: None,
                    lastname: None,
                    email: None,
                },],
                source: Span {
                    data: "Jane_    Q, Doe",
                    line: 1,
                    col: 1,
                    offset: 0,
                },
            }
        );
    }

    #[test]
    fn one_name() {
        let mut parser = Parser::default();

        let al = crate::document::AuthorLine::parse(
            crate::Span::new("John <john@example.com>"),
            &mut parser,
        );

        assert_eq!(
            al,
            AuthorLine {
                authors: &[Author {
                    name: "John",
                    firstname: "John",
                    middlename: None,
                    lastname: None,
                    email: Some("john@example.com",),
                },],
                source: Span {
                    data: "John <john@example.com>",
                    line: 1,
                    col: 1,
                    offset: 0,
                },
            }
        );
    }

    #[test]
    fn underscore_join() {
        let mut parser = Parser::default();

        let al =
            crate::document::AuthorLine::parse(crate::Span::new("Mary_Sue Brontë"), &mut parser);

        assert_eq!(
            al,
            AuthorLine {
                authors: &[Author {
                    name: "Mary Sue Brontë", // Underscore replaced with space
                    firstname: "Mary Sue",   // Underscore replaced with space
                    middlename: None,
                    lastname: Some("Brontë",),
                    email: None,
                },],
                source: Span {
                    data: "Mary_Sue Brontë",
                    line: 1,
                    col: 1,
                    offset: 0,
                },
            }
        );
    }

    #[test]
    fn greek() {
        let mut parser = Parser::default();

        let al = crate::document::AuthorLine::parse(
            crate::Span::new("Αλέξανδρος Παπαδόπουλος"),
            &mut parser,
        );

        assert_eq!(
            al,
            AuthorLine {
                authors: &[Author {
                    name: "Αλέξανδρος Παπαδόπουλος",
                    firstname: "Αλέξανδρος",
                    middlename: None,
                    lastname: Some("Παπαδόπουλος",),
                    email: None,
                },],
                source: Span {
                    data: "Αλέξανδρος Παπαδόπουλος",
                    line: 1,
                    col: 1,
                    offset: 0,
                },
            }
        );
    }

    #[test]
    fn japanese() {
        let mut parser = Parser::default();

        let al = crate::document::AuthorLine::parse(crate::Span::new("山田太郎"), &mut parser);

        assert_eq!(
            al,
            AuthorLine {
                authors: &[Author {
                    name: "山田太郎",
                    firstname: "山田太郎",
                    middlename: None,
                    lastname: None,
                    email: None,
                },],
                source: Span {
                    data: "山田太郎",
                    line: 1,
                    col: 1,
                    offset: 0,
                },
            }
        );
    }

    #[test]
    fn arabic() {
        let mut parser = Parser::default();

        let al = crate::document::AuthorLine::parse(crate::Span::new("عبد_الله"), &mut parser);

        assert_eq!(
            al,
            AuthorLine {
                authors: &[Author {
                    name: "عبد الله",      // Underscore replaced with space
                    firstname: "عبد الله", // Underscore replaced with space
                    middlename: None,
                    lastname: None,
                    email: None,
                },],
                source: Span {
                    data: "عبد_الله",
                    line: 1,
                    col: 1,
                    offset: 0,
                },
            }
        );
    }

    #[test]
    fn underscore_replacement_in_all_name_parts() {
        let mut parser = Parser::default();

        let al = crate::document::AuthorLine::parse(
            crate::Span::new("John_Paul Mary_Jane Smith_Jones <email@example.com>"),
            &mut parser,
        );

        assert_eq!(
            al,
            AuthorLine {
                authors: &[Author {
                    name: "John Paul Mary Jane Smith Jones", // Underscore replaced with space
                    firstname: "John Paul",                  // Underscore replaced with space
                    middlename: Some("Mary Jane"),           // Underscore replaced with space
                    lastname: Some("Smith Jones"),           // Underscore replaced with space
                    email: Some("email@example.com"),
                },],
                source: Span {
                    data: "John_Paul Mary_Jane Smith_Jones <email@example.com>",
                    line: 1,
                    col: 1,
                    offset: 0,
                },
            }
        );
    }

    #[test]
    fn multiple_underscores_in_name_parts() {
        let mut parser = Parser::default();

        let al =
            crate::document::AuthorLine::parse(crate::Span::new("A_B_C D_E_F G_H_I"), &mut parser);

        assert_eq!(
            al,
            AuthorLine {
                authors: &[Author {
                    name: "A B C D E F G H I", // Multiple underscores replaced with spaces
                    firstname: "A B C",        // Multiple underscores replaced with spaces
                    middlename: Some("D E F"), // Multiple underscores replaced with spaces
                    lastname: Some("G H I"),   // Multiple underscores replaced with spaces
                    email: None,
                },],
                source: Span {
                    data: "A_B_C D_E_F G_H_I",
                    line: 1,
                    col: 1,
                    offset: 0,
                },
            }
        );
    }

    #[test]
    fn underscore_replacement_with_attribute_substitution() {
        let mut parser = Parser::default()
            .with_intrinsic_attribute("first-part", "John_Paul", ModificationContext::Anywhere)
            .with_intrinsic_attribute("last-part", "Smith_Jones", ModificationContext::Anywhere);

        let al = crate::document::AuthorLine::parse(
            crate::Span::new("{first-part} {last-part} <email@example.com>"),
            &mut parser,
        );

        // Note: This test documents the current behavior where attribute
        // substitution happens after parsing, which results in HTML
        // encoding of the angle brackets. The underscore replacement
        // should still work on the attribute-substituted values.
        assert_eq!(
            al,
            AuthorLine {
                authors: &[Author {
                    name: "John Paul Smith Jones &lt;email@example.com&gt;", /* Underscore
                                                                              * replaced
                                                                              * with space */
                    firstname: "John Paul Smith Jones &lt;email@example.com&gt;", /* Underscore
                                                                                   * replaced with
                                                                                   * space */
                    middlename: None,
                    lastname: None,
                    email: None,
                },],
                source: Span {
                    data: "{first-part} {last-part} <email@example.com>",
                    line: 1,
                    col: 1,
                    offset: 0,
                },
            }
        );
    }

    #[test]
    fn attr_sub_email() {
        let mut parser = Parser::default()
            .with_intrinsic_attribute(
                "jane-email",
                "jane@example.com",
                ModificationContext::Anywhere,
            )
            .with_intrinsic_attribute(
                "john-email",
                "john@example.com",
                ModificationContext::Anywhere,
            );

        let al = crate::document::AuthorLine::parse(
            crate::Span::new("Jane Smith <{jane-email}>; John Doe <{john-email}>"),
            &mut parser,
        );

        assert_eq!(
            al,
            AuthorLine {
                authors: &[
                    Author {
                        name: "Jane Smith",
                        firstname: "Jane",
                        middlename: None,
                        lastname: Some("Smith",),
                        email: Some("jane@example.com",),
                    },
                    Author {
                        name: "John Doe",
                        firstname: "John",
                        middlename: None,
                        lastname: Some("Doe",),
                        email: Some("john@example.com",),
                    },
                ],
                source: Span {
                    data: "Jane Smith <{jane-email}>; John Doe <{john-email}>",
                    line: 1,
                    col: 1,
                    offset: 0,
                },
            }
        );
    }

    #[test]
    fn attr_sub_applied_after_parsing() {
        // This is to demonstrate compatibility with Ruby asciidoctor behavior.
        // In that implementation, the attribute substitution is applied
        // *after* parsing for individual authors, which results in the
        // unexpected treatment that the entire list is one author with
        // mangled results.
        let mut parser = Parser::default().with_intrinsic_attribute(
            "author-list",
            "Jane Smith <jane@example.com>; John Doe <john@example.com>",
            ModificationContext::Anywhere,
        );

        let al = crate::document::AuthorLine::parse(crate::Span::new("{author-list}"), &mut parser);

        assert_eq!(
            al,
            AuthorLine {
                authors: &[Author {
                    name: "Jane Smith <jane@example.com>; John Doe <john@example.com>",
                    firstname: "Jane Smith <jane@example.com>; John Doe <john@example.com>",
                    middlename: None,
                    lastname: None,
                    email: None,
                },],
                source: Span {
                    data: "{author-list}",
                    line: 1,
                    col: 1,
                    offset: 0,
                },
            }
        );
    }

    #[test]
    fn attr_sub_for_individual_author() {
        let mut parser = Parser::default().with_intrinsic_attribute(
            "full-author",
            "John Doe <john@example.com>",
            ModificationContext::Anywhere,
        );

        let al = crate::document::AuthorLine::parse(crate::Span::new("{full-author}"), &mut parser);

        assert_eq!(
            al,
            AuthorLine {
                authors: &[Author {
                    name: "John Doe <john@example.com>",
                    firstname: "John Doe <john@example.com>",
                    middlename: None,
                    lastname: None,
                    email: None,
                },],
                source: Span {
                    data: "{full-author}",
                    line: 1,
                    col: 1,
                    offset: 0,
                },
            }
        );
    }

    #[test]
    fn err_individual_name_components_as_attributes() {
        // This approach doesn't work in Ruby AsciiDoctor either.
        let mut parser = Parser::default()
            .with_intrinsic_attribute("first-name", "Jane", ModificationContext::Anywhere)
            .with_intrinsic_attribute("last-name", "Smith", ModificationContext::Anywhere)
            .with_intrinsic_attribute(
                "author-email",
                "jane@example.com",
                ModificationContext::Anywhere,
            );

        let al = crate::document::AuthorLine::parse(
            crate::Span::new("{first-name} {last-name} <{author-email}>"),
            &mut parser,
        );

        assert_eq!(
            al,
            AuthorLine {
                authors: &[Author {
                    name: "Jane Smith &lt;jane@example.com&gt;",
                    firstname: "Jane Smith &lt;jane@example.com&gt;",
                    middlename: None,
                    lastname: None,
                    email: None,
                },],
                source: Span {
                    data: "{first-name} {last-name} <{author-email}>",
                    line: 1,
                    col: 1,
                    offset: 0,
                },
            }
        );
    }

    #[test]
    fn sets_author_attributes_single_author_with_all_parts() {
        let mut parser = Parser::default();
        let _doc = parser.parse("= Document Title\nKismet R. Lee <kismet@asciidoctor.org>");

        // Primary author attributes
        assert_eq!(
            parser.attribute_value("author"),
            InterpretedValue::Value("Kismet R. Lee")
        );
        assert_eq!(
            parser.attribute_value("firstname"),
            InterpretedValue::Value("Kismet")
        );
        assert_eq!(
            parser.attribute_value("middlename"),
            InterpretedValue::Value("R.")
        );
        assert_eq!(
            parser.attribute_value("lastname"),
            InterpretedValue::Value("Lee")
        );
        assert_eq!(
            parser.attribute_value("authorinitials"),
            InterpretedValue::Value("KRL")
        );
        assert_eq!(
            parser.attribute_value("email"),
            InterpretedValue::Value("kismet@asciidoctor.org")
        );
    }

    #[test]
    fn sets_author_attributes_single_author_without_middle_name() {
        let mut parser = Parser::default();
        let _doc = parser.parse("= Document Title\nDoc Writer <doc@example.com>");

        assert_eq!(
            parser.attribute_value("author"),
            InterpretedValue::Value("Doc Writer")
        );
        assert_eq!(
            parser.attribute_value("firstname"),
            InterpretedValue::Value("Doc")
        );
        assert_eq!(
            parser.attribute_value("middlename"),
            InterpretedValue::Unset
        );
        assert_eq!(
            parser.attribute_value("lastname"),
            InterpretedValue::Value("Writer")
        );
        assert_eq!(
            parser.attribute_value("authorinitials"),
            InterpretedValue::Value("DW")
        );
        assert_eq!(
            parser.attribute_value("email"),
            InterpretedValue::Value("doc@example.com")
        );
    }

    #[test]
    fn sets_author_attributes_single_author_first_name_only() {
        let mut parser = Parser::default();
        let _doc = parser.parse("= Document Title\nJohn <john@example.com>");

        assert_eq!(
            parser.attribute_value("author"),
            InterpretedValue::Value("John")
        );
        assert_eq!(
            parser.attribute_value("firstname"),
            InterpretedValue::Value("John")
        );
        assert_eq!(
            parser.attribute_value("middlename"),
            InterpretedValue::Unset
        );
        assert_eq!(parser.attribute_value("lastname"), InterpretedValue::Unset);
        assert_eq!(
            parser.attribute_value("authorinitials"),
            InterpretedValue::Value("J")
        );
        assert_eq!(
            parser.attribute_value("email"),
            InterpretedValue::Value("john@example.com")
        );
    }

    #[test]
    fn sets_author_attributes_single_author_without_email() {
        let mut parser = Parser::default();
        let _doc = parser.parse("= Document Title\nMary Sue Brontë");

        assert_eq!(
            parser.attribute_value("author"),
            InterpretedValue::Value("Mary Sue Brontë")
        );
        assert_eq!(
            parser.attribute_value("firstname"),
            InterpretedValue::Value("Mary")
        );
        assert_eq!(
            parser.attribute_value("middlename"),
            InterpretedValue::Value("Sue")
        );
        assert_eq!(
            parser.attribute_value("lastname"),
            InterpretedValue::Value("Brontë")
        );
        assert_eq!(
            parser.attribute_value("authorinitials"),
            InterpretedValue::Value("MSB")
        );
        assert_eq!(parser.attribute_value("email"), InterpretedValue::Unset);
    }

    #[test]
    fn sets_author_attributes_multiple_authors() {
        let mut parser = Parser::default();
        let _doc = parser
            .parse("= Document Title\nJane Smith <jane@example.com>; John Doe <john@example.com>");

        // First author (primary)
        assert_eq!(
            parser.attribute_value("author"),
            InterpretedValue::Value("Jane Smith")
        );
        assert_eq!(
            parser.attribute_value("firstname"),
            InterpretedValue::Value("Jane")
        );
        assert_eq!(
            parser.attribute_value("lastname"),
            InterpretedValue::Value("Smith")
        );
        assert_eq!(
            parser.attribute_value("authorinitials"),
            InterpretedValue::Value("JS")
        );
        assert_eq!(
            parser.attribute_value("email"),
            InterpretedValue::Value("jane@example.com")
        );

        // First author, also exposed under explicit `_1`-suffixed names because
        // more than one author is present.
        assert_eq!(
            parser.attribute_value("author_1"),
            InterpretedValue::Value("Jane Smith")
        );
        assert_eq!(
            parser.attribute_value("firstname_1"),
            InterpretedValue::Value("Jane")
        );
        assert_eq!(
            parser.attribute_value("lastname_1"),
            InterpretedValue::Value("Smith")
        );
        assert_eq!(
            parser.attribute_value("authorinitials_1"),
            InterpretedValue::Value("JS")
        );
        assert_eq!(
            parser.attribute_value("email_1"),
            InterpretedValue::Value("jane@example.com")
        );

        // Second author
        assert_eq!(
            parser.attribute_value("author_2"),
            InterpretedValue::Value("John Doe")
        );
        assert_eq!(
            parser.attribute_value("firstname_2"),
            InterpretedValue::Value("John")
        );
        assert_eq!(
            parser.attribute_value("lastname_2"),
            InterpretedValue::Value("Doe")
        );
        assert_eq!(
            parser.attribute_value("authorinitials_2"),
            InterpretedValue::Value("JD")
        );
        assert_eq!(
            parser.attribute_value("email_2"),
            InterpretedValue::Value("john@example.com")
        );

        // Verify middlename attributes are unset for all authors.
        assert_eq!(
            parser.attribute_value("middlename"),
            InterpretedValue::Unset
        );
        assert_eq!(
            parser.attribute_value("middlename_1"),
            InterpretedValue::Unset
        );
        assert_eq!(
            parser.attribute_value("middlename_2"),
            InterpretedValue::Unset
        );

        // The combined, comma-joined `authors` attribute lists every author.
        assert_eq!(
            parser.attribute_value("authors"),
            InterpretedValue::Value("Jane Smith, John Doe")
        );
    }

    #[test]
    fn single_author_sets_combined_authors_but_no_indexed_names() {
        let mut parser = Parser::default();
        let _doc = parser.parse("= Document Title\nKismet R. Lee <kismet@asciidoctor.org>");

        // For a single author, the combined `authors` attribute equals the
        // primary `author` attribute ...
        assert_eq!(
            parser.attribute_value("authors"),
            InterpretedValue::Value("Kismet R. Lee")
        );

        // ... and no `_1`-suffixed names are derived (those appear only when
        // more than one author is present).
        assert_eq!(parser.attribute_value("author_1"), InterpretedValue::Unset);
        assert_eq!(
            parser.attribute_value("firstname_1"),
            InterpretedValue::Unset
        );
        assert_eq!(
            parser.attribute_value("lastname_1"),
            InterpretedValue::Unset
        );
    }

    #[test]
    fn sets_author_attributes_unicode_names() {
        let mut parser = Parser::default();
        let _doc = parser.parse("= Document Title\nΑλέξανδρος Μ. Παπαδόπουλος");

        assert_eq!(
            parser.attribute_value("author"),
            InterpretedValue::Value("Αλέξανδρος Μ. Παπαδόπουλος")
        );
        assert_eq!(
            parser.attribute_value("firstname"),
            InterpretedValue::Value("Αλέξανδρος")
        );
        assert_eq!(
            parser.attribute_value("middlename"),
            InterpretedValue::Value("Μ.")
        );
        assert_eq!(
            parser.attribute_value("lastname"),
            InterpretedValue::Value("Παπαδόπουλος")
        );
        assert_eq!(
            parser.attribute_value("authorinitials"),
            InterpretedValue::Value("ΑΜΠ")
        );
    }

    #[test]
    fn semicolon_in_character_reference_not_treated_as_separator() {
        let mut parser = Parser::default();

        let al = crate::document::AuthorLine::parse(
            crate::Span::new("AsciiDoc&#174;{empty} WG; Another Author"),
            &mut parser,
        );

        assert_eq!(
            al,
            AuthorLine {
                authors: &[
                    Author {
                        name: "AsciiDoc&#174; WG",
                        firstname: "AsciiDoc&#174;",
                        middlename: None,
                        lastname: Some("WG"),
                        email: None,
                    },
                    Author {
                        name: "Another Author",
                        firstname: "Another",
                        middlename: None,
                        lastname: Some("Author"),
                        email: None,
                    },
                ],
                source: Span {
                    data: "AsciiDoc&#174;{empty} WG; Another Author",
                    line: 1,
                    col: 1,
                    offset: 0,
                },
            }
        );
    }

    #[test]
    fn skips_blank_and_trailing_author_entries() {
        // https://github.com/asciidoc-rs/asciidoc-parser/issues/757: the author
        // line is split on a semicolon followed by a space or the end of the
        // line, so the blank middle entry and the trailing bare `;` are both
        // dropped instead of leaving the trailing `;` attached to the last
        // author.
        let mut parser = Parser::default();

        let al = crate::document::AuthorLine::parse(
            crate::Span::new("Doc Writer; ; John Smith <john.smith@asciidoc.org>;"),
            &mut parser,
        );

        assert_eq!(
            al,
            AuthorLine {
                authors: &[
                    Author {
                        name: "Doc Writer",
                        firstname: "Doc",
                        middlename: None,
                        lastname: Some("Writer"),
                        email: None,
                    },
                    Author {
                        name: "John Smith",
                        firstname: "John",
                        middlename: None,
                        lastname: Some("Smith"),
                        email: Some("john.smith@asciidoc.org"),
                    },
                ],
                source: Span {
                    data: "Doc Writer; ; John Smith <john.smith@asciidoc.org>;",
                    line: 1,
                    col: 1,
                    offset: 0,
                },
            }
        );
    }

    #[test]
    fn semicolon_not_followed_by_space_is_single_author() {
        // A semicolon that is not followed by a space (or end of line) does not
        // separate authors.
        let mut parser = Parser::default();

        let al = crate::document::AuthorLine::parse(
            crate::Span::new("Joe Doe;Smith Johnson"),
            &mut parser,
        );

        assert_eq!(al.authors().len(), 1);
    }

    #[test]
    fn character_reference_followed_by_space_not_treated_as_separator() {
        // The terminating `;` of a character reference must not split the
        // author even when it is followed by a space.
        let mut parser = Parser::default();

        let al = crate::document::AuthorLine::parse(
            crate::Span::new("AsciiDoc&#174; WG; Another Author"),
            &mut parser,
        );

        assert_eq!(
            al,
            AuthorLine {
                authors: &[
                    Author {
                        name: "AsciiDoc&#174; WG",
                        firstname: "AsciiDoc&#174;",
                        middlename: None,
                        lastname: Some("WG"),
                        email: None,
                    },
                    Author {
                        name: "Another Author",
                        firstname: "Another",
                        middlename: None,
                        lastname: Some("Author"),
                        email: None,
                    },
                ],
                source: Span {
                    data: "AsciiDoc&#174; WG; Another Author",
                    line: 1,
                    col: 1,
                    offset: 0,
                },
            }
        );
    }

    #[test]
    fn invalid_named_entity_does_not_suppress_separator() {
        // A literal `&word;` sequence is not a numeric character reference, so
        // its semicolon still separates authors when followed by a space. Only
        // numeric references (`&#nnn;`) guard against splitting.
        let mut parser = Parser::default();

        let al = crate::document::AuthorLine::parse(
            crate::Span::new("Alice &Development; Bob"),
            &mut parser,
        );

        assert_eq!(
            al,
            AuthorLine {
                authors: &[
                    Author {
                        // The bare `&` is not a numeric character reference, so
                        // the header substitution group escapes it — unlike a
                        // `&#nnn;` reference, which is preserved.
                        name: "Alice &amp;Development",
                        firstname: "Alice",
                        middlename: None,
                        lastname: Some("&amp;Development"),
                        email: None,
                    },
                    Author {
                        name: "Bob",
                        firstname: "Bob",
                        middlename: None,
                        lastname: None,
                        email: None,
                    },
                ],
                source: Span {
                    data: "Alice &Development; Bob",
                    line: 1,
                    col: 1,
                    offset: 0,
                },
            }
        );
    }

    #[test]
    fn comprehensive_author_attribute_test() {
        // This test verifies that all author attribute types work correctly for
        // multiple authors, including edge cases like missing middle names and
        // emails.

        let mut parser = Parser::default();
        let doc = parser.parse("= Document Title\nFirst Second Last <first@example.com>; Only First; A B C <abc@example.com>; No Email Guy");

        assert_eq!(
            parser.attribute_value("author"),
            InterpretedValue::Value("First Second Last")
        );

        assert_eq!(
            parser.attribute_value("firstname"),
            InterpretedValue::Value("First")
        );

        assert_eq!(
            parser.attribute_value("middlename"),
            InterpretedValue::Value("Second")
        );

        assert_eq!(
            parser.attribute_value("lastname"),
            InterpretedValue::Value("Last")
        );

        assert_eq!(
            parser.attribute_value("authorinitials"),
            InterpretedValue::Value("FSL")
        );

        assert_eq!(
            parser.attribute_value("email"),
            InterpretedValue::Value("first@example.com")
        );

        assert_eq!(
            parser.attribute_value("author_2"),
            InterpretedValue::Value("Only First")
        );

        assert_eq!(
            parser.attribute_value("firstname_2"),
            InterpretedValue::Value("Only")
        );

        assert_eq!(
            parser.attribute_value("middlename_2"),
            InterpretedValue::Unset
        );

        assert_eq!(
            parser.attribute_value("lastname_2"),
            InterpretedValue::Value("First")
        );

        assert_eq!(
            parser.attribute_value("authorinitials_2"),
            InterpretedValue::Value("OF")
        );

        assert_eq!(parser.attribute_value("email_2"), InterpretedValue::Unset);

        assert_eq!(
            parser.attribute_value("author_3"),
            InterpretedValue::Value("A B C")
        );

        assert_eq!(
            parser.attribute_value("firstname_3"),
            InterpretedValue::Value("A")
        );

        assert_eq!(
            parser.attribute_value("middlename_3"),
            InterpretedValue::Value("B")
        );

        assert_eq!(
            parser.attribute_value("lastname_3"),
            InterpretedValue::Value("C")
        );

        assert_eq!(
            parser.attribute_value("authorinitials_3"),
            InterpretedValue::Value("ABC")
        );

        assert_eq!(
            parser.attribute_value("email_3"),
            InterpretedValue::Value("abc@example.com")
        );

        assert_eq!(
            parser.attribute_value("author_4"),
            InterpretedValue::Value("No Email Guy")
        );

        assert_eq!(
            parser.attribute_value("firstname_4"),
            InterpretedValue::Value("No")
        );

        assert_eq!(
            parser.attribute_value("middlename_4"),
            InterpretedValue::Value("Email")
        );

        assert_eq!(
            parser.attribute_value("lastname_4"),
            InterpretedValue::Value("Guy")
        );

        assert_eq!(
            parser.attribute_value("authorinitials_4"),
            InterpretedValue::Value("NEG")
        );

        assert_eq!(parser.attribute_value("email_4"), InterpretedValue::Unset);

        assert_eq!(
            doc,
            Document {
                header: Header {
                    title_source: Some(Span {
                        data: "Document Title",
                        line: 1,
                        col: 3,
                        offset: 2,
                    },),
                    title: Some("Document Title",),
                    attributes: &[],
                    author_line: Some(AuthorLine {
                        authors: &[
                            Author {
                                name: "First Second Last",
                                firstname: "First",
                                middlename: Some("Second",),
                                lastname: Some("Last",),
                                email: Some("first@example.com",),
                            },
                            Author {
                                name: "Only First",
                                firstname: "Only",
                                middlename: None,
                                lastname: Some("First",),
                                email: None,
                            },
                            Author {
                                name: "A B C",
                                firstname: "A",
                                middlename: Some("B",),
                                lastname: Some("C",),
                                email: Some("abc@example.com",),
                            },
                            Author {
                                name: "No Email Guy",
                                firstname: "No",
                                middlename: Some("Email",),
                                lastname: Some("Guy",),
                                email: None,
                            },
                        ],
                        source: Span {
                            data: "First Second Last <first@example.com>; Only First; A B C <abc@example.com>; No Email Guy",
                            line: 2,
                            col: 1,
                            offset: 17,
                        },
                    },),
                    revision_line: None,
                    comments: &[],
                    source: Span {
                        data: "= Document Title\nFirst Second Last <first@example.com>; Only First; A B C <abc@example.com>; No Email Guy",
                        line: 1,
                        col: 1,
                        offset: 0,
                    },
                },
                blocks: &[],
                source: Span {
                    data: "= Document Title\nFirst Second Last <first@example.com>; Only First; A B C <abc@example.com>; No Email Guy",
                    line: 1,
                    col: 1,
                    offset: 0,
                },
                warnings: &[],
                source_map: SourceMap(&[]),
                catalog: Catalog::default(),
            }
        );
    }

    mod not_a_name {
        use crate::tests::prelude::*;

        fn rendered(source: &str) -> String {
            let doc = Parser::default().parse(source);
            doc.child_blocks()
                .last()
                .and_then(|b| b.rendered_content())
                .unwrap_or_default()
                .to_string()
        }

        #[test]
        fn line_that_does_not_match_is_a_single_first_name() {
            // `&` is not a name character, so the line does not match the
            // author pattern and the whole line becomes the first name
            // (#1672, item 9).
            assert_eq!(
                rendered(
                    "= T\nTom & Jerry\n\n{author} / {firstname} / {middlename} / {lastname} / {authorinitials}"
                ),
                "Tom &amp; Jerry / Tom &amp; Jerry / {middlename} / {lastname} / T"
            );
        }

        #[test]
        fn surrounding_whitespace_stops_an_entry_matching() {
            // A space before the `;` stays on the first entry, which therefore
            // does not match the author pattern. With a second author on the
            // line, the escaped single name then differs from the line text
            // and is partitioned again as a names-only value, so its email is
            // never split off.
            assert_eq!(
                rendered(
                    "= T\nJohn Doe <j@example.com> ; Jane Roe\n\n{author} / {email} / {firstname} / {middlename} / {lastname} / {author_2}"
                ),
                "John Doe &lt;<a href=\"mailto:j@example.com\">j@example.com</a>&gt; / {email} / John / Doe / &lt;<a href=\"mailto:j@example.com\">j@example.com</a>&gt; / Jane Roe"
            );

            // The separator consumes only one space after the `;`.
            assert_eq!(
                rendered("= T\nA B;  C D\n\n{author_2} / {firstname_2} / {lastname_2}"),
                "C D / C D / {lastname_2}"
            );

            // So does leading whitespace on the line itself.
            assert_eq!(
                rendered("= T\n John Doe\n\n{author} / {firstname} / {lastname}"),
                "John Doe / John Doe / {lastname}"
            );
        }

        #[test]
        fn reference_in_email_keeps_compound_name() {
            // The entry matches the author pattern as written, so the
            // reference is only in its email and the name is not partitioned
            // again: `Ann_Marie` stays one first name, as in Asciidoctor.
            assert_eq!(
                rendered(
                    ":mail: a@b\n= T\nAnn_Marie Jenson <{mail}>; Bob Jones\n\n{author} / {firstname} / {middlename} / {lastname} / {authorinitials} / {email}"
                ),
                "Ann Marie Jenson / Ann Marie / {middlename} / Jenson / AJ / a@b"
            );
        }

        #[test]
        fn reference_in_name_keeps_joining_underscore() {
            // The reference stops the entry matching as written, so the whole
            // substituted entry (`Ann_Marie Jenson`) is partitioned again, and
            // its underscore still joins `Ann Marie`, as in Asciidoctor.
            assert_eq!(
                rendered(
                    ":fn: Ann\n= T\n{fn}_Marie Jenson; Bob Jones\n\n{author} / {firstname} / {middlename} / {lastname} / {authorinitials} / {author_2}"
                ),
                "Ann Marie Jenson / Ann Marie / {middlename} / Jenson / AJ / Bob Jones"
            );
        }

        #[test]
        fn entry_that_resolves_to_nothing_names_no_author() {
            // Among several authors, an entry that the substitutions leave
            // with no name at all is left out: Asciidoctor 2.0.26 skips the
            // empty `author_N` value when it partitions the values again.
            for line in ["{empty}; Jane Doe", "Jane Doe; {empty}"] {
                assert_eq!(
                    rendered(&format!(
                        "= T\n{line}\n\n{{author}} / {{firstname}} / {{lastname}} / {{authorinitials}} / {{authors}} / {{authorcount}}"
                    )),
                    "Jane Doe / Jane / Doe / JD / Jane Doe / 1",
                    "line: {line:?}"
                );
            }

            // The authors that remain are numbered without a gap.
            assert_eq!(
                rendered(
                    "= T\nA B; {empty}; C D\n\n{author} / {authors} / {authorcount} / {author_1} / {author_2}"
                ),
                "A B / A B, C D / 2 / A B / C D"
            );
        }

        #[test]
        fn entry_that_resolves_to_nothing_is_counted_until_the_header_ends() {
            // The author line counts its entries as it is read, so a header
            // line below it sees the entry that names no author counted. The
            // end of the header assigns the number of authors that remain,
            // even over an entry that changed the count or unset it. Each
            // expectation is the output of Asciidoctor 2.0.26.
            assert_eq!(
                rendered("= T\n{empty}; Jane Doe\n:x: {authorcount}\n\n{x} / {authorcount}"),
                "2 / 1"
            );

            assert_eq!(
                rendered("= T\n{empty}; Jane Doe\n:authorcount: 5\n\n{authorcount}"),
                "1"
            );

            assert_eq!(
                rendered("= T\n{empty}; Jane Doe\n:!authorcount:\n\n{authorcount}"),
                "1"
            );

            // A line that names every author it counted leaves the count to
            // an entry below it.
            assert_eq!(
                rendered("= T\nA B; C D\n:authorcount: 5\n\n{authorcount}"),
                "5"
            );
        }
    }
}
