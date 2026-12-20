use super::{MatchedItem, Span};
use crate::internal::is_word_char;

impl<'src> Span<'src> {
    /// Split the span, consuming a [block macro] name if found.
    ///
    /// A macro name begins with a word character (a letter, numeral, or
    /// underscore) and continues with any number of word or `-` characters
    /// (e.g., `image`, `toc`, or `foo-bar`). This mirrors the name capture of
    /// Asciidoctor's `BlockMacroRx` (`#{CG_WORD}[#{CC_WORD}-]*`), except that —
    /// as elsewhere in this crate — a "word character" is restricted to ASCII
    /// (`[A-Za-z0-9_]`); accepting the full Unicode word class is tracked
    /// separately. (The same name grammar governs inline macros, but the sole
    /// caller today parses block macros.)
    ///
    /// [block macro]: https://docs.asciidoctor.org/asciidoc/latest/macros/block-macro-processor/
    pub(crate) fn take_block_macro_name(self) -> Option<MatchedItem<'src, Self>> {
        let mut chars = self.data.char_indices();

        let (_, c) = chars.next()?;
        if !is_attr_name_start(c) {
            return None;
        }

        for (index, c) in chars {
            if !is_block_macro_name_continuation(c) {
                return Some(self.into_parse_result(index));
            }
        }

        Some(self.into_parse_result(self.len()))
    }

    /// Split the span, consuming an attribute name if found.
    ///
    /// An [attribute name] begins with a word character (a letter, numeral, or
    /// underscore) and continues with any number of word, `-`, or `.`
    /// characters (e.g., `see-also`, `_foo`, `foo.foo`, or `é`). This mirrors
    /// Asciidoctor's `AttributeList::NameRx` (`#{CG_WORD}[#{CC_WORD}\-.]*`),
    /// whose word class is Unicode's `\p{Word}` (see
    /// [`is_word_char`]), so a non-ASCII
    /// letter starts and continues a name as an ASCII one does.
    ///
    /// [attribute name]: https://docs.asciidoctor.org/asciidoc/latest/attributes/positional-and-named-attributes/#attribute-list-parsing
    pub(crate) fn take_attr_name(self) -> Option<MatchedItem<'src, Self>> {
        let mut chars = self.data.char_indices();

        let (_, c) = chars.next()?;
        if !is_attr_name_start(c) {
            return None;
        }

        for (index, c) in chars {
            if !is_attr_name_continuation(c) {
                return Some(self.into_parse_result(index));
            }
        }

        Some(self.into_parse_result(self.len()))
    }

    /// Split the span, consuming the raw name of an [attribute entry].
    ///
    /// The name of an attribute entry begins with a [word character] (any
    /// Unicode letter, digit, or `_`, matching Asciidoctor's `\p{Word}`) and
    /// runs up to — but not including — the closing colon (`:`) that terminates
    /// it. Mirroring Asciidoctor's
    /// `AttributeEntryRx` (whose capture is `!?#{CG_WORD}[^:]*`), the
    /// characters after the first are otherwise unconstrained: the raw name may
    /// contain spaces and other characters that are not valid in a canonical
    /// attribute name (e.g. `Author Initials` or `Foo 3^ # - Bar[`).
    ///
    /// The name ends with its line: Asciidoctor matches an entry against a
    /// single line, so a line that has no closing colon is not the start of an
    /// entry that a colon on a later line would close.
    ///
    /// Returns `None` when the span is empty or does not begin with a word
    /// character. When the span's first line contains no colon, the rest of
    /// that line is consumed as the name (the caller then fails to find the
    /// terminating colon).
    ///
    /// IMPORTANT: This function performs no normalization. The captured name is
    /// sanitized — lower-cased, with every character that is not a word
    /// character or `-` stripped — before it is used as an attribute key, so
    /// `URL-Repo` becomes `url-repo` and `Author Initials` becomes
    /// `authorinitials`. See `remap_attr_name` in the parser.
    ///
    /// [attribute entry]: https://docs.asciidoctor.org/asciidoc/latest/attributes/names-and-values/#user-defined
    /// [word character]: crate::internal::is_word_char
    pub(crate) fn take_user_attr_name(self) -> Option<MatchedItem<'src, Self>> {
        let first = self.data.chars().next()?;
        if !is_word_char(first) {
            return None;
        }

        match self.position(|c| matches!(c, ':' | '\n' | '\r')) {
            Some(index) => Some(self.into_parse_result(index)),
            None => Some(self.into_parse_result(self.len())),
        }
    }

    /// Returns [`true`] if the span properly forms an [XML Name].
    ///
    /// [XML Name]: https://www.w3.org/TR/REC-xml/#NT-Name
    pub(crate) fn is_xml_name(self) -> bool {
        let mut chars = self.data.chars();

        if let Some(c) = chars.next() {
            match c {
                ':' | '_' => (),
                '\u{037e}' => {
                    return false;
                }
                _ => {
                    if !c.is_alphabetic() {
                        return false;
                    }
                }
            }
        } else {
            return false;
        }

        chars.all(|c| match c {
            ':' | '_' | '.' | '-' | '\u{00b7}' => true,
            '\u{037e}' => false,
            _ => c.is_alphanumeric(),
        })
    }

    /// Split the span, consuming one quoted string if found.
    ///
    /// A string is defined as a single quote or double quote character,
    /// followed by any number of other characters, and terminated by a matching
    /// single or double quote character.
    ///
    /// The single or double quote may be included in the string by preceding it
    /// with a backslash. No other backslash escape sequences are recognized.
    ///
    /// **IMPORTANT:** The [`Span`] that is returned does not include the start
    /// or ending quote, but _does_ include (without transformation) any
    /// escaped quotes.
    pub(crate) fn take_quoted_string(self) -> Option<MatchedItem<'src, Self>> {
        let mut chars = self.data.char_indices();

        let delimiter = match chars.next() {
            Some((_, '\'')) => '\'',
            Some((_, '"')) => '"',
            _ => {
                return None;
            }
        };

        let mut prev_was_backslash = false;

        for (index, c) in chars {
            if c == delimiter && !prev_was_backslash {
                return Some(MatchedItem {
                    item: self.slice(1..index),
                    after: self.slice_from(index + 1..),
                });
            }
            prev_was_backslash = c == '\\';
        }

        // Didn't find closing delimiter.
        None
    }

    /// Given a second [`Span`], which must be a trailing remainder of `self`,
    /// return the portion of `self` that excludes the second (remainder).
    ///
    /// Note that the trailing remainder condition is not enforced.
    pub(crate) fn trim_remainder(self, after: Span<'src>) -> Span<'src> {
        let offset = (self.offset + self.len()).min(after.offset);

        if offset <= self.offset {
            // Invalid input: We'll respond with an empty slice.
            self.slice(0..0)
        } else {
            let trim_len = offset - self.offset;
            self.slice(0..trim_len)
        }
    }
}

/// Returns `true` when `c` may begin an attribute-list name token: a (Unicode)
/// word character, as Asciidoctor's `\p{Word}`. See [`Span::take_attr_name`].
fn is_attr_name_start(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_' || (!c.is_ascii() && is_word_char(c))
}

/// Returns `true` when `c` may continue an attribute-list name token: a
/// (Unicode) word character, a hyphen, or a dot. See [`Span::take_attr_name`].
fn is_attr_name_continuation(c: char) -> bool {
    is_attr_name_start(c) || c == '-' || c == '.'
}

/// Returns `true` when `c` may continue a macro name token: an ASCII word
/// character or a hyphen. See [`Span::take_block_macro_name`].
fn is_block_macro_name_continuation(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_' || c == '-'
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    mod take_block_macro_name {
        use crate::tests::prelude::*;

        #[test]
        fn empty_source() {
            let span = crate::Span::default();
            assert!(span.take_block_macro_name().is_none());
        }

        #[test]
        fn starts_with_non_word() {
            let span = crate::Span::new("#not-a-proper-name");
            assert!(span.take_block_macro_name().is_none());
        }

        #[test]
        fn starts_with_hyphen() {
            let span = crate::Span::new("-not-a-proper-name");
            assert!(span.take_block_macro_name().is_none());
        }

        #[test]
        fn starts_with_number() {
            // A numeral is a word character, so it may begin a macro name
            // (Asciidoctor's `BlockMacroRx` accepts a leading digit).
            let span = crate::Span::new("9x!");
            let mi = span.take_block_macro_name().unwrap();

            assert_eq!(
                mi.item,
                Span {
                    data: "9x",
                    line: 1,
                    col: 1,
                    offset: 0
                }
            );

            assert_eq!(
                mi.after,
                Span {
                    data: "!",
                    line: 1,
                    col: 3,
                    offset: 2
                }
            );
        }

        #[test]
        fn stops_at_non_name_char() {
            let span = crate::Span::new("x#");
            let mi = span.take_block_macro_name().unwrap();

            assert_eq!(
                mi.item,
                Span {
                    data: "x",
                    line: 1,
                    col: 1,
                    offset: 0
                }
            );

            assert_eq!(
                mi.after,
                Span {
                    data: "#",
                    line: 1,
                    col: 2,
                    offset: 1
                }
            );
        }

        #[test]
        fn stops_at_dot() {
            // Unlike an attribute name, a macro name does not include `.`, so
            // the dot terminates the name.
            let span = crate::Span::new("foo.bar::baz[]");
            let mi = span.take_block_macro_name().unwrap();

            assert_eq!(
                mi.item,
                Span {
                    data: "foo",
                    line: 1,
                    col: 1,
                    offset: 0
                }
            );

            assert_eq!(
                mi.after,
                Span {
                    data: ".bar::baz[]",
                    line: 1,
                    col: 4,
                    offset: 3
                }
            );
        }

        #[test]
        fn alpha_numeric() {
            let span = crate::Span::new("i94!");
            let mi = span.take_block_macro_name().unwrap();

            assert_eq!(
                mi.item,
                Span {
                    data: "i94",
                    line: 1,
                    col: 1,
                    offset: 0
                }
            );

            assert_eq!(
                mi.after,
                Span {
                    data: "!",
                    line: 1,
                    col: 4,
                    offset: 3
                }
            );
        }

        #[test]
        fn starts_with_underscore() {
            let span = crate::Span::new("_i94!");
            let mi = span.take_block_macro_name().unwrap();

            assert_eq!(
                mi.item,
                Span {
                    data: "_i94",
                    line: 1,
                    col: 1,
                    offset: 0
                }
            );

            assert_eq!(
                mi.after,
                Span {
                    data: "!",
                    line: 1,
                    col: 5,
                    offset: 4
                }
            );
        }

        #[test]
        fn contains_underscores() {
            let span = crate::Span::new("blah_blah_94 = foo");
            let mi = span.take_block_macro_name().unwrap();

            assert_eq!(
                mi.item,
                Span {
                    data: "blah_blah_94",
                    line: 1,
                    col: 1,
                    offset: 0
                }
            );

            assert_eq!(
                mi.after,
                Span {
                    data: " = foo",
                    line: 1,
                    col: 13,
                    offset: 12
                }
            );
        }

        #[test]
        fn contains_hyphens() {
            // Hyphens are valid continuation characters, so `blah-blah-94` is a
            // single macro name token.
            let span = crate::Span::new("blah-blah-94 = foo");
            let mi = span.take_block_macro_name().unwrap();

            assert_eq!(
                mi.item,
                Span {
                    data: "blah-blah-94",
                    line: 1,
                    col: 1,
                    offset: 0
                }
            );

            assert_eq!(
                mi.after,
                Span {
                    data: " = foo",
                    line: 1,
                    col: 13,
                    offset: 12
                }
            );
        }

        #[test]
        fn stops_at_eof() {
            let span = crate::Span::new("xyz");
            let mi = span.take_block_macro_name().unwrap();

            assert_eq!(
                mi.item,
                Span {
                    data: "xyz",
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
                    col: 4,
                    offset: 3
                }
            );
        }
    }

    mod take_attr_name {
        use crate::tests::prelude::*;

        #[test]
        fn empty_source() {
            let span = crate::Span::default();
            assert!(span.take_attr_name().is_none());
        }

        #[test]
        fn starts_with_non_word() {
            let span = crate::Span::new("#not-a-proper-name");
            assert!(span.take_attr_name().is_none());
        }

        #[test]
        fn starts_with_hyphen() {
            let span = crate::Span::new("-not-a-proper-name");
            assert!(span.take_attr_name().is_none());
        }

        #[test]
        fn unicode_word_characters() {
            // Asciidoctor's `NameRx` is `\p{Word}`-based, so a non-ASCII letter
            // (or a mark) starts and continues a name; a non-word symbol does
            // not.
            let mi = crate::Span::new("\u{e9}t\u{e9}-2.x=\u{e8}")
                .take_attr_name()
                .unwrap();
            assert_eq!(mi.item.data(), "\u{e9}t\u{e9}-2.x");
            assert_eq!(mi.after.data(), "=\u{e8}");

            let mi = crate::Span::new("e\u{301}=1").take_attr_name().unwrap();
            assert_eq!(mi.item.data(), "e\u{301}");

            assert!(crate::Span::new("\u{2022}x").take_attr_name().is_none());
        }

        #[test]
        fn stops_at_non_ident() {
            let span = crate::Span::new("x#");
            let mi = span.take_attr_name().unwrap();

            assert_eq!(
                mi.item,
                Span {
                    data: "x",
                    line: 1,
                    col: 1,
                    offset: 0
                }
            );

            assert_eq!(
                mi.after,
                Span {
                    data: "#",
                    line: 1,
                    col: 2,
                    offset: 1
                }
            );
        }

        #[test]
        fn numeric() {
            let span = crate::Span::new("94!");
            let mi = span.take_attr_name().unwrap();

            assert_eq!(
                mi.item,
                Span {
                    data: "94",
                    line: 1,
                    col: 1,
                    offset: 0
                }
            );

            assert_eq!(
                mi.after,
                Span {
                    data: "!",
                    line: 1,
                    col: 3,
                    offset: 2
                }
            );
        }

        #[test]
        fn contains_hyphens() {
            let span = crate::Span::new("blah-blah-94 = foo");
            let mi = span.take_attr_name().unwrap();

            assert_eq!(
                mi.item,
                Span {
                    data: "blah-blah-94",
                    line: 1,
                    col: 1,
                    offset: 0
                }
            );

            assert_eq!(
                mi.after,
                Span {
                    data: " = foo",
                    line: 1,
                    col: 13,
                    offset: 12
                }
            );
        }

        #[test]
        fn stops_at_eof() {
            let span = crate::Span::new("xyz");
            let mi = span.take_attr_name().unwrap();

            assert_eq!(
                mi.item,
                Span {
                    data: "xyz",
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
                    col: 4,
                    offset: 3
                }
            );
        }

        #[test]
        fn starts_with_underscore() {
            // A leading underscore is a word character, so it may begin an
            // attribute name (Asciidoctor's `NameRx` accepts `_foo`).
            let span = crate::Span::new("_foo = bar");
            let mi = span.take_attr_name().unwrap();

            assert_eq!(
                mi.item,
                Span {
                    data: "_foo",
                    line: 1,
                    col: 1,
                    offset: 0
                }
            );

            assert_eq!(
                mi.after,
                Span {
                    data: " = bar",
                    line: 1,
                    col: 5,
                    offset: 4
                }
            );
        }

        #[test]
        fn contains_dots_and_underscores() {
            // Dots and (non-leading) underscores are valid continuation
            // characters, so `foo.foo` and `foo_foo` are single name tokens.
            let span = crate::Span::new("foo.foo_bar = baz");
            let mi = span.take_attr_name().unwrap();

            assert_eq!(
                mi.item,
                Span {
                    data: "foo.foo_bar",
                    line: 1,
                    col: 1,
                    offset: 0
                }
            );

            assert_eq!(
                mi.after,
                Span {
                    data: " = baz",
                    line: 1,
                    col: 12,
                    offset: 11
                }
            );
        }
    }

    mod take_user_attr_name {
        use crate::tests::prelude::*;

        #[test]
        fn empty_source() {
            let span = crate::Span::default();
            assert!(span.take_user_attr_name().is_none());
        }

        #[test]
        fn starts_with_non_word() {
            let span = crate::Span::new("#not-a-proper-name");
            assert!(span.take_user_attr_name().is_none());
        }

        #[test]
        fn starts_with_hyphen() {
            let span = crate::Span::new("-not-a-proper-name");
            assert!(span.take_user_attr_name().is_none());
        }

        #[test]
        fn stops_at_colon() {
            let span = crate::Span::new("foo: bar");
            let mi = span.take_user_attr_name().unwrap();

            assert_eq!(
                mi.item,
                Span {
                    data: "foo",
                    line: 1,
                    col: 1,
                    offset: 0
                }
            );

            assert_eq!(
                mi.after,
                Span {
                    data: ": bar",
                    line: 1,
                    col: 4,
                    offset: 3
                }
            );
        }

        #[test]
        fn captures_non_word_chars() {
            // The raw name runs up to the closing colon and may contain spaces
            // and other characters that are not valid in a canonical attribute
            // name; sanitization happens later (see `remap_attr_name`).
            let span = crate::Span::new("Foo 3^ # - Bar[: x");
            let mi = span.take_user_attr_name().unwrap();

            assert_eq!(
                mi.item,
                Span {
                    data: "Foo 3^ # - Bar[",
                    line: 1,
                    col: 1,
                    offset: 0
                }
            );

            assert_eq!(
                mi.after,
                Span {
                    data: ": x",
                    line: 1,
                    col: 16,
                    offset: 15
                }
            );
        }

        #[test]
        fn stops_at_end_of_line() {
            // A colon on a later line does not close the name.
            for (source, after) in [
                ("remark only\n\nbody: text", "\n\nbody: text"),
                ("remark only\r\nbody: text", "\r\nbody: text"),
            ] {
                let mi = crate::Span::new(source).take_user_attr_name().unwrap();
                assert_eq!(mi.item.data(), "remark only");
                assert_eq!(mi.after.data(), after);
            }
        }

        #[test]
        fn numeric() {
            let span = crate::Span::new("94: x");
            let mi = span.take_user_attr_name().unwrap();

            assert_eq!(
                mi.item,
                Span {
                    data: "94",
                    line: 1,
                    col: 1,
                    offset: 0
                }
            );

            assert_eq!(
                mi.after,
                Span {
                    data: ": x",
                    line: 1,
                    col: 3,
                    offset: 2
                }
            );
        }

        #[test]
        fn unicode_word_chars() {
            // A name may begin with (and contain) any Unicode word character,
            // not just ASCII, so `:café:` is recognized as an attribute entry.
            let span = crate::Span::new("café: x");
            let mi = span.take_user_attr_name().unwrap();

            assert_eq!(
                mi.item,
                Span {
                    data: "café",
                    line: 1,
                    col: 1,
                    offset: 0
                }
            );

            assert_eq!(
                mi.after,
                Span {
                    data: ": x",
                    line: 1,
                    col: 5,
                    offset: 5
                }
            );
        }

        #[test]
        fn contains_hyphens() {
            let span = crate::Span::new("blah-blah-94: foo");
            let mi = span.take_user_attr_name().unwrap();

            assert_eq!(
                mi.item,
                Span {
                    data: "blah-blah-94",
                    line: 1,
                    col: 1,
                    offset: 0
                }
            );

            assert_eq!(
                mi.after,
                Span {
                    data: ": foo",
                    line: 1,
                    col: 13,
                    offset: 12
                }
            );
        }

        #[test]
        fn stops_at_eof() {
            let span = crate::Span::new("xyz");
            let mi = span.take_user_attr_name().unwrap();

            assert_eq!(
                mi.item,
                Span {
                    data: "xyz",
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
                    col: 4,
                    offset: 3
                }
            );
        }
    }

    #[test]
    fn is_xml_name() {
        assert!(!crate::Span::default().is_xml_name());
        assert!(crate::Span::new("a").is_xml_name());
        assert!(crate::Span::new("a9").is_xml_name());

        assert!(crate::Span::new("install").is_xml_name());
        assert!(crate::Span::new("data-structures").is_xml_name());
        assert!(crate::Span::new("error-handling").is_xml_name());
        assert!(crate::Span::new("subject-and-body").is_xml_name());
        assert!(crate::Span::new("unset_an_attribute").is_xml_name());
        assert!(crate::Span::new(":a").is_xml_name());
        assert!(crate::Span::new("_a").is_xml_name());

        assert!(!crate::Span::new("install the gem").is_xml_name());
        assert!(!crate::Span::new("3 blind mice").is_xml_name());
        assert!(!crate::Span::new("-about-the-author").is_xml_name());
        assert!(!crate::Span::new("\u{037e}abc").is_xml_name());
        assert!(!crate::Span::new("ab\u{037e}c").is_xml_name());
    }

    mod take_quoted_string {
        use crate::tests::prelude::*;

        #[test]
        fn empty_source() {
            let span = crate::Span::default();
            assert!(span.take_quoted_string().is_none());
        }

        #[test]
        fn unterminated_double_quote() {
            let span = crate::Span::new("\"xxx");
            assert!(span.take_quoted_string().is_none());
        }

        #[test]
        fn double_quoted_string() {
            let span = crate::Span::new("\"abc\"def");
            let mi = span.take_quoted_string().unwrap();

            assert_eq!(
                mi.item,
                Span {
                    data: "abc",
                    line: 1,
                    col: 2,
                    offset: 1
                }
            );

            assert_eq!(
                mi.after,
                Span {
                    data: "def",
                    line: 1,
                    col: 6,
                    offset: 5
                }
            );
        }

        #[test]
        fn double_quoted_with_escape() {
            let span = crate::Span::new("\"a\\\"bc\"def");
            let mi = span.take_quoted_string().unwrap();

            assert_eq!(
                mi.item,
                Span {
                    data: "a\\\"bc",
                    line: 1,
                    col: 2,
                    offset: 1
                }
            );

            assert_eq!(
                mi.after,
                Span {
                    data: "def",
                    line: 1,
                    col: 8,
                    offset: 7
                }
            );
        }

        #[test]
        fn double_quoted_with_single_quote() {
            let span = crate::Span::new("\"a'bc\"def");
            let mi = span.take_quoted_string().unwrap();

            assert_eq!(
                mi.item,
                Span {
                    data: "a'bc",
                    line: 1,
                    col: 2,
                    offset: 1
                }
            );

            assert_eq!(
                mi.after,
                Span {
                    data: "def",
                    line: 1,
                    col: 7,
                    offset: 6
                }
            );
        }

        #[test]
        fn unterminated_single_quote() {
            let span = crate::Span::new("'xxx");
            assert!(span.take_quoted_string().is_none());
        }

        #[test]
        fn single_quoted_string() {
            let span = crate::Span::new("'abc'def");
            let mi = span.take_quoted_string().unwrap();

            assert_eq!(
                mi.item,
                Span {
                    data: "abc",
                    line: 1,
                    col: 2,
                    offset: 1
                }
            );

            assert_eq!(
                mi.after,
                Span {
                    data: "def",
                    line: 1,
                    col: 6,
                    offset: 5
                }
            );
        }

        #[test]
        fn single_quoted_with_escape() {
            let span = crate::Span::new("'a\\'bc'def");
            let mi = span.take_quoted_string().unwrap();

            assert_eq!(
                mi.item,
                Span {
                    data: "a\\'bc",
                    line: 1,
                    col: 2,
                    offset: 1
                }
            );

            assert_eq!(
                mi.after,
                Span {
                    data: "def",
                    line: 1,
                    col: 8,
                    offset: 7
                }
            );
        }

        #[test]
        fn single_quoted_with_double_quote() {
            let span = crate::Span::new("'a\"bc'def");
            let mi = span.take_quoted_string().unwrap();

            assert_eq!(
                mi.item,
                Span {
                    data: "a\"bc",
                    line: 1,
                    col: 2,
                    offset: 1
                }
            );

            assert_eq!(
                mi.after,
                Span {
                    data: "def",
                    line: 1,
                    col: 7,
                    offset: 6
                }
            );
        }
    }

    mod trim_remainder {
        use crate::tests::prelude::*;

        fn advanced_span(source: &'static str, skip: usize) -> crate::Span<'static> {
            let span = crate::Span::new(source);
            span.slice_from(skip..)
        }

        #[test]
        fn empty_spans() {
            let source = advanced_span("abcdef", 6);
            let after = crate::Span::default();

            assert_eq!(
                source.trim_remainder(after),
                Span {
                    data: "",
                    line: 1,
                    col: 7,
                    offset: 6
                }
            );
        }

        #[test]
        fn rem_equals_source() {
            let source = advanced_span("abcdef", 6);
            let after = crate::Span::new("abcdef");

            assert_eq!(
                source.trim_remainder(after),
                Span {
                    data: "",
                    line: 1,
                    col: 7,
                    offset: 6
                }
            );
        }

        #[test]
        fn rem_too_long() {
            // This is nonsense input, but we should at least not panic in this
            // case.

            let source = advanced_span("abcdef", 6);
            let after = crate::Span::new("abcdef_bogus_bogus");

            assert_eq!(
                source.trim_remainder(after),
                Span {
                    data: "",
                    line: 1,
                    col: 7,
                    offset: 6
                }
            );
        }

        #[test]
        fn rem_is_subset_of_source() {
            let source = advanced_span("abcdef", 2);
            let after = advanced_span("abcdef", 4);

            assert_eq!(
                source.trim_remainder(after),
                Span {
                    data: "cd",
                    line: 1,
                    col: 3,
                    offset: 2
                }
            );
        }

        #[test]
        fn rem_is_incomplete_subset_of_source() {
            let source = crate::Span::new("abc\ndef\n");
            let line1 = source.take_normalized_line();
            let line2 = line1.after.take_line();

            assert_eq!(
                source.trim_remainder(line2.item),
                Span {
                    data: "abc\n",
                    line: 1,
                    col: 1,
                    offset: 0
                }
            );
        }
    }
}
