use super::Span;

impl Span<'_> {
    /// Return a [`Span`] that is the same as the source, but with any trailing
    /// space or tab characters removed.
    pub(crate) fn trim_trailing_whitespace(&self) -> Self {
        // IMPORTANT: We don't use `str::trim_end` because Rust's definition of
        // whitespace doesn't match Asciidoc's definition.
        let new_len = self
            .data
            .trim_end_matches([' ', '\t', '\n', '\r', '\x0C', '\x0B'])
            .len();
        self.slice(0..new_len)
    }

    /// Return a [`Span`] that is the same as the source, but with any leading
    /// and trailing whitespace removed.
    ///
    /// Unlike [`trim_trailing_whitespace`](Self::trim_trailing_whitespace),
    /// this uses Rust's definition of whitespace (as [`str::trim`] does),
    /// which includes non-ASCII whitespace such as U+00A0 NO-BREAK SPACE.
    /// The returned span keeps its document-relative position.
    pub(crate) fn trim_surrounding_whitespace(&self) -> Self {
        let trimmed_start = self.data.trim_start();
        let start = self.data.len() - trimmed_start.len();
        let end = start + trimmed_start.trim_end().len();
        self.slice(start..end)
    }

    /// Return a [`Span`] that is the same as the source, but a single trailing
    /// line-ending (if found) removed.
    pub(crate) fn trim_trailing_line_end(&self) -> Self {
        if self.ends_with("\r\n") {
            self.slice(0..self.len() - 2)
        } else if self.ends_with('\n') {
            self.slice(0..self.len() - 1)
        } else {
            *self
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    mod trim_trailing_whitespace {
        use crate::tests::prelude::*;

        #[test]
        fn empty_source() {
            let s = crate::Span::default().trim_trailing_whitespace();

            assert_eq!(
                s,
                Span {
                    data: "",
                    line: 1,
                    col: 1,
                    offset: 0,
                }
            );
        }

        #[test]
        fn nothing_to_trim() {
            let s = crate::Span::new("foo").trim_trailing_whitespace();

            assert_eq!(
                s,
                Span {
                    data: "foo",
                    line: 1,
                    col: 1,
                    offset: 0,
                }
            );
        }

        #[test]
        fn space_in_middle() {
            let s = crate::Span::new("foo bar").trim_trailing_whitespace();

            assert_eq!(
                s,
                Span {
                    data: "foo bar",
                    line: 1,
                    col: 1,
                    offset: 0,
                }
            );
        }

        #[test]
        fn trailing_space() {
            let s = crate::Span::new("foo ").trim_trailing_whitespace();

            assert_eq!(
                s,
                Span {
                    data: "foo",
                    line: 1,
                    col: 1,
                    offset: 0,
                }
            );
        }

        #[test]
        fn trailing_newlines() {
            let s = crate::Span::new("foo\n\n").trim_trailing_whitespace();

            assert_eq!(
                s,
                Span {
                    data: "foo",
                    line: 1,
                    col: 1,
                    offset: 0,
                }
            );
        }
    }

    mod trim_surrounding_whitespace {
        use crate::tests::prelude::*;

        #[test]
        fn empty_source() {
            let s = crate::Span::default().trim_surrounding_whitespace();

            assert_eq!(
                s,
                Span {
                    data: "",
                    line: 1,
                    col: 1,
                    offset: 0,
                }
            );
        }

        #[test]
        fn whitespace_only() {
            let s = crate::Span::new(" \t\n ").trim_surrounding_whitespace();

            // An all-whitespace span trims to an empty span at its end.
            assert_eq!(
                s,
                Span {
                    data: "",
                    line: 2,
                    col: 2,
                    offset: 4,
                }
            );
        }

        #[test]
        fn space_in_middle() {
            let s = crate::Span::new("foo bar").trim_surrounding_whitespace();

            assert_eq!(
                s,
                Span {
                    data: "foo bar",
                    line: 1,
                    col: 1,
                    offset: 0,
                }
            );
        }

        #[test]
        fn leading_and_trailing_whitespace() {
            let s = crate::Span::new("\n  Café \t\n").trim_surrounding_whitespace();

            assert_eq!(
                s,
                Span {
                    data: "Café",
                    line: 2,
                    col: 3,
                    offset: 3,
                }
            );
        }

        #[test]
        fn non_ascii_whitespace() {
            let s = crate::Span::new("\u{a0}foo\u{3000}").trim_surrounding_whitespace();

            assert_eq!(
                s,
                Span {
                    data: "foo",
                    line: 1,
                    col: 2,
                    offset: 2,
                }
            );
        }
    }

    mod trim_trailing_line_end {
        use crate::tests::prelude::*;

        #[test]
        fn empty_source() {
            let s = crate::Span::default().trim_trailing_line_end();

            assert_eq!(
                s,
                Span {
                    data: "",
                    line: 1,
                    col: 1,
                    offset: 0,
                }
            );
        }

        #[test]
        fn nothing_to_trim() {
            let s = crate::Span::new("foo").trim_trailing_line_end();

            assert_eq!(
                s,
                Span {
                    data: "foo",
                    line: 1,
                    col: 1,
                    offset: 0,
                }
            );
        }

        #[test]
        fn space_in_middle() {
            let s = crate::Span::new("foo bar").trim_trailing_line_end();

            assert_eq!(
                s,
                Span {
                    data: "foo bar",
                    line: 1,
                    col: 1,
                    offset: 0,
                }
            );
        }

        #[test]
        fn trailing_space() {
            let s = crate::Span::new("foo ").trim_trailing_line_end();

            assert_eq!(
                s,
                Span {
                    data: "foo ",
                    line: 1,
                    col: 1,
                    offset: 0,
                }
            );
        }

        #[test]
        fn trailing_newlines() {
            let s = crate::Span::new("foo\n\n").trim_trailing_line_end();

            assert_eq!(
                s,
                Span {
                    data: "foo\n",
                    line: 1,
                    col: 1,
                    offset: 0,
                }
            );
        }

        #[test]
        fn trailing_windows_newlines() {
            let s = crate::Span::new("foo\n\r\n").trim_trailing_line_end();

            assert_eq!(
                s,
                Span {
                    data: "foo\n",
                    line: 1,
                    col: 1,
                    offset: 0,
                }
            );
        }
    }
}
