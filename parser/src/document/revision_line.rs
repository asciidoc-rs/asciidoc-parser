use std::sync::LazyLock;

use regex::Regex;

use crate::{
    HasSpan, Parser, Span,
    content::{Content, SubstitutionGroup, inline_builder::AnchorCatalog},
};

/// The revision line is the line directly after the author line in the document
/// header. When the content on this line is structured correctly, the processor
/// assigns the content to the built-in `revnumber`, `revdate`, and `revremark`
/// attributes.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RevisionLine<'src> {
    revnumber: Option<String>,
    revdate: String,
    revremark: Option<String>,
    source: Span<'src>,
}

impl<'src> RevisionLine<'src> {
    /// Parses the revision line, assigning the `revnumber`, `revdate` and
    /// `revremark` attributes it supplies except those for which `keep`
    /// returns `true`: in Asciidoctor a revision line only assigns an
    /// attribute the document has not already assigned, so a `:revnumber:`
    /// entry above the line wins over it.
    pub(crate) fn parse(
        source: Span<'src>,
        parser: &mut Parser,
        keep: impl Fn(&str) -> bool,
    ) -> Self {
        let (left_of_colon, revremark) = if let Some(colon) = source.data().find(':') {
            (
                source.slice_to(..colon),
                Some(source.slice_from(colon + 1..).trim_surrounding_whitespace()),
            )
        } else {
            (source, None)
        };

        let (revnumber, revdate) = if let Some(comma) = left_of_colon.data().find(',') {
            // When there's a comma, we have a revision number followed by a
            // date.
            let rev_trimmed = left_of_colon
                .slice_to(..comma)
                .trim_surrounding_whitespace();

            let cleaned_rev = strip_non_numeric_prefix(rev_trimmed);

            (
                Some(cleaned_rev),
                Some(
                    left_of_colon
                        .slice_from(comma + 1..)
                        .trim_surrounding_whitespace(),
                ),
            )
        } else {
            // No comma: Check if this is a standalone revision number.
            let trimmed = left_of_colon.trim_surrounding_whitespace();
            if is_valid_standalone_revision(trimmed.data()) {
                // This is a standalone revision number (like "v1.2.3").
                let cleaned_rev = strip_non_numeric_prefix(trimmed);
                (Some(cleaned_rev), None)
            } else {
                // This is just a date or other content, not a revision number.
                (None, Some(trimmed))
            }
        };

        // Resolve attribute references *before* recording the built-in
        // `revnumber`/`revdate`/`revremark` document attributes, so a revision
        // component written as an attribute reference (e.g.
        // `{project-version}`) is reflected in `doc.attr` with its
        // value resolved rather than as the raw `{...}` text.
        let assign = |parser: &mut Parser, name: &str, value: &str| {
            if !keep(name) {
                parser.set_attribute_by_value_from_header(name, value);
            }
        };

        let revnumber = revnumber.map(|span| {
            let resolved = apply_header_subs(span, parser);
            assign(parser, "revnumber", &resolved);
            resolved
        });

        let revdate = revdate.map_or_else(String::new, |span| {
            let resolved = apply_header_subs(span, parser);
            if !resolved.is_empty() {
                assign(parser, "revdate", &resolved);
            }
            resolved
        });

        let revremark = revremark.map(|span| {
            let resolved = apply_header_subs(span, parser);
            assign(parser, "revremark", &resolved);
            resolved
        });

        Self {
            revnumber,
            revdate,
            revremark,
            source,
        }
    }

    /// Returns the revision number, if present.
    ///
    /// The document’s revision number or version is assigned to the built-in
    /// `revnumber` attribute. When assigned using the revision line, the
    /// version must contain at least one number, and, if it isn’t followed by a
    /// date or remark, it must begin with the letter `v` (e.g., `v7.0.6`). Any
    /// letters or symbols preceding the number, including `v`, are dropped when
    /// the document is rendered. If `revnumber` is set with an attribute entry,
    /// it doesn’t have to contain a number and the entire value is displayed in
    /// the rendered document.
    pub fn revnumber(&self) -> Option<&str> {
        self.revnumber.as_deref()
    }

    /// Returns the revision date.
    ///
    /// The date the revision was completed is assigned to the built-in
    /// `revdate` attribute. If the date is assigned using the revision line, it
    /// must be separated from the version by a comma (e.g., `78.1,
    /// 2020-10-10`). The date can contain letters, numbers, symbols, and
    /// attribute references.
    pub fn revdate(&self) -> &str {
        &self.revdate
    }

    /// Returns the revision remark, if present.
    ///
    /// Remarks about the revision of the document are assigned to the built-in
    /// `revremark` attribute. The remark must be separated by a colon (`:`)
    /// from the version or revision date when assigned using the revision line.
    pub fn revremark(&self) -> Option<&str> {
        self.revremark.as_deref()
    }
}

impl<'src> HasSpan<'src> for RevisionLine<'src> {
    fn span(&self) -> Span<'src> {
        self.source
    }
}

fn apply_header_subs(source: Span<'_>, parser: &Parser) -> String {
    let mut content = Content::from_span(source);
    SubstitutionGroup::Header.apply_cataloging(&mut content, parser, None, AnchorCatalog::None);

    content.rendered().to_string()
}

fn is_valid_standalone_revision(s: &str) -> bool {
    STANDALONE_REVISION.is_match(s)
}

fn strip_non_numeric_prefix(span: Span<'_>) -> Span<'_> {
    NON_NUMERIC_PREFIX
        .captures(span.data())
        .and_then(|captures| captures.get(1))
        .map_or(span, |m| span.slice(m.range()))
}

static STANDALONE_REVISION: LazyLock<Regex> = LazyLock::new(|| {
    #[allow(clippy::unwrap_used)]
    Regex::new(r"^v\d").unwrap()
});

static NON_NUMERIC_PREFIX: LazyLock<Regex> = LazyLock::new(|| {
    // Strip any leading run of characters that are neither a digit nor the
    // start of an attribute reference (`{`). Stopping at `{` preserves a
    // revision number written purely as an attribute reference (e.g.
    // `v{project-version}` keeps `{project-version}` for later
    // substitution) instead of dropping the whole value because it contains
    // no literal digit.
    #[allow(clippy::unwrap_used)]
    Regex::new(r"^[^0-9{]*(.*)$").unwrap()
});

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use crate::{Span, tests::prelude::*};

    #[test]
    fn v_prefix_standalone() {
        let mut parser = Parser::default();
        let result =
            crate::document::RevisionLine::parse(Span::new("v1.2.3"), &mut parser, |_| false);

        assert_eq!(result.revnumber(), Some("1.2.3"));
        assert_eq!(result.revdate(), "");
        assert_eq!(result.revremark(), None);
    }

    #[test]
    fn standalone_number_without_v_prefix() {
        let mut parser = Parser::default();
        let result =
            crate::document::RevisionLine::parse(Span::new("1.2.3"), &mut parser, |_| false);

        // According to Asciidoctor behavior, standalone numbers without "v" are
        // not revision numbers.
        assert_eq!(result.revnumber(), None);
        assert_eq!(result.revdate(), "1.2.3");
        assert_eq!(result.revremark(), None);
    }

    #[test]
    fn other_prefix_standalone() {
        let mut parser = Parser::default();
        let result =
            crate::document::RevisionLine::parse(Span::new("LPR1.2.3"), &mut parser, |_| false);

        // Other prefixes don't have special standalone treatment.
        assert_eq!(result.revnumber(), None);
        assert_eq!(result.revdate(), "LPR1.2.3");
        assert_eq!(result.revremark(), None);
    }

    #[test]
    fn v_prefix_with_comma_and_date() {
        let mut parser = Parser::default();
        let result = crate::document::RevisionLine::parse(
            Span::new("v1.2.3, 2023-01-15"),
            &mut parser,
            |_| false,
        );

        assert_eq!(result.revnumber(), Some("1.2.3"));
        assert_eq!(result.revdate(), "2023-01-15");
        assert_eq!(result.revremark(), None);
    }

    #[test]
    fn other_prefix_with_comma_and_date() {
        let mut parser = Parser::default();
        let result = crate::document::RevisionLine::parse(
            Span::new("LPR1.2.3, 2023-01-15"),
            &mut parser,
            |_| false,
        );

        // With comma, other prefixes should be stripped from revision number.
        assert_eq!(result.revnumber(), Some("1.2.3"));
        assert_eq!(result.revdate(), "2023-01-15");
        assert_eq!(result.revremark(), None);
    }

    #[test]
    fn revision_with_colon_and_remark() {
        let mut parser = Parser::default();
        let result = crate::document::RevisionLine::parse(
            Span::new("v1.2.3: A great release"),
            &mut parser,
            |_| false,
        );

        assert_eq!(result.revnumber(), Some("1.2.3"));
        assert_eq!(result.revdate(), "");
        assert_eq!(result.revremark(), Some("A great release"));
    }

    #[test]
    fn full_revision_line() {
        let mut parser = Parser::default();
        let result = crate::document::RevisionLine::parse(
            Span::new("v2.1.0, 2023-12-25: Christmas release"),
            &mut parser,
            |_| false,
        );

        assert_eq!(result.revnumber(), Some("2.1.0"));
        assert_eq!(result.revdate(), "2023-12-25");
        assert_eq!(result.revremark(), Some("Christmas release"));
    }

    #[test]
    fn only_date() {
        let mut parser = Parser::default();
        let result =
            crate::document::RevisionLine::parse(Span::new("2023-01-15"), &mut parser, |_| false);

        // Just a date, no revision number.
        assert_eq!(result.revnumber(), None);
        assert_eq!(result.revdate(), "2023-01-15");
        assert_eq!(result.revremark(), None);
    }

    #[test]
    fn date_with_remark() {
        let mut parser = Parser::default();
        let result = crate::document::RevisionLine::parse(
            Span::new("2023-01-15: New year update"),
            &mut parser,
            |_| false,
        );

        assert_eq!(result.revnumber(), None);
        assert_eq!(result.revdate(), "2023-01-15");
        assert_eq!(result.revremark(), Some("New year update"));
    }

    #[test]
    fn whitespace_handling() {
        let mut parser = Parser::default();
        let result = crate::document::RevisionLine::parse(
            Span::new("  v1.0.0  ,   Jan 1, 2023   :   Initial release  "),
            &mut parser,
            |_| false,
        );

        assert_eq!(result.revnumber(), Some("1.0.0"));
        assert_eq!(result.revdate(), "Jan 1, 2023");
        assert_eq!(result.revremark(), Some("Initial release"));
    }

    #[test]
    fn v_only_no_digits() {
        let mut parser = Parser::default();
        let result = crate::document::RevisionLine::parse(Span::new("v"), &mut parser, |_| false);

        // "v" without digits should not be treated as a standalone revision.
        assert_eq!(result.revnumber(), None);
        assert_eq!(result.revdate(), "v");
        assert_eq!(result.revremark(), None);
    }

    #[test]
    fn complex_version_with_v() {
        let mut parser = Parser::default();
        let result =
            crate::document::RevisionLine::parse(Span::new("v1.2.3-beta.1"), &mut parser, |_| {
                false
            });

        assert_eq!(result.revnumber(), Some("1.2.3-beta.1"));
        assert_eq!(result.revdate(), "");
        assert_eq!(result.revremark(), None);
    }

    #[test]
    fn numeric_prefix_stripped() {
        let mut parser = Parser::default();
        let result = crate::document::RevisionLine::parse(
            Span::new("abc123def, 2023-01-01"),
            &mut parser,
            |_| false,
        );

        // Non-numeric prefix should be stripped, leaving "123def".
        assert_eq!(result.revnumber(), Some("123def"));
        assert_eq!(result.revdate(), "2023-01-01");
        assert_eq!(result.revremark(), None);
    }

    #[test]
    fn no_numeric_content() {
        let mut parser = Parser::default();
        let result = crate::document::RevisionLine::parse(
            Span::new("nodigits, 2023-01-01"),
            &mut parser,
            |_| false,
        );

        // When there are no digits, the prefix stripping should leave empty
        // string.
        assert_eq!(result.revnumber(), Some(""));
        assert_eq!(result.revdate(), "2023-01-01");
        assert_eq!(result.revremark(), None);
    }

    #[test]
    fn comma_form_prefix_stops_at_attribute_reference() {
        // Mirrors Asciidoctor's `RevisionInfoLineRx`, whose revision-number
        // prefix class is `[^\d{]*`: the leading run stops at `{`, so an
        // attribute reference survives prefix removal and is then resolved by
        // the header substitutions. With the referenced attribute undefined the
        // reference is preserved verbatim (default `attribute-missing` skips
        // it).
        let mut parser = Parser::default();
        let result = crate::document::RevisionLine::parse(
            Span::new("v{draft}, 2024-01-01"),
            &mut parser,
            |_| false,
        );

        assert_eq!(result.revnumber(), Some("{draft}"));
        assert_eq!(result.revdate(), "2024-01-01");
        assert_eq!(result.revremark(), None);
    }

    #[test]
    fn comma_form_prefix_absorbs_escape_before_reference() {
        // Also mirrors Asciidoctor: the `[^\d{]*` prefix absorbs any leading
        // characters up to the first `{` — including a backslash — so
        // `v\{draft}1` yields `{draft}1`, an active reference the header
        // substitutions then resolve when `draft` is defined.
        let mut parser = Parser::default().with_intrinsic_attribute(
            "draft",
            "beta",
            ModificationContext::Anywhere,
        );
        let result = crate::document::RevisionLine::parse(
            Span::new("v\\{draft}1, 2024-01-01"),
            &mut parser,
            |_| false,
        );

        assert_eq!(result.revnumber(), Some("beta1"));
        assert_eq!(result.revdate(), "2024-01-01");
        assert_eq!(result.revremark(), None);
    }

    #[test]
    fn sets_document_attributes_with_all_components() {
        let mut parser = Parser::default();
        let _result = crate::document::RevisionLine::parse(
            Span::new("v2.1.0, 2023-12-25: Christmas release"),
            &mut parser,
            |_| false,
        );

        assert_eq!(parser.attribute_value("revnumber").as_str(), Some("2.1.0"));

        assert_eq!(
            parser.attribute_value("revdate").as_str(),
            Some("2023-12-25")
        );

        assert_eq!(
            parser.attribute_value("revremark").as_str(),
            Some("Christmas release")
        );
    }

    #[test]
    fn sets_document_attributes_revision_number_only() {
        let mut parser = Parser::default();
        let _result =
            crate::document::RevisionLine::parse(Span::new("v1.2.3"), &mut parser, |_| false);

        assert_eq!(parser.attribute_value("revnumber").as_str(), Some("1.2.3"));

        // No date component was given, so `revdate` stays unset (matching
        // Asciidoctor's `nil`), unlike `RevisionLine::revdate()` which always
        // returns a `&str` and is `""` here.
        assert_eq!(parser.attribute_value("revdate").as_str(), None);
        assert_eq!(parser.attribute_value("revremark").as_str(), None);
    }

    #[test]
    fn sets_document_attributes_date_only() {
        let mut parser = Parser::default();
        let _result =
            crate::document::RevisionLine::parse(Span::new("2023-01-15"), &mut parser, |_| false);

        assert_eq!(parser.attribute_value("revnumber").as_str(), None);

        assert_eq!(
            parser.attribute_value("revdate").as_str(),
            Some("2023-01-15")
        );

        assert_eq!(parser.attribute_value("revremark").as_str(), None);
    }

    #[test]
    fn sets_document_attributes_date_with_remark() {
        let mut parser = Parser::default();
        let _result = crate::document::RevisionLine::parse(
            Span::new("2023-01-15: New year update"),
            &mut parser,
            |_| false,
        );

        assert_eq!(parser.attribute_value("revnumber").as_str(), None);

        assert_eq!(
            parser.attribute_value("revdate").as_str(),
            Some("2023-01-15")
        );

        assert_eq!(
            parser.attribute_value("revremark").as_str(),
            Some("New year update")
        );
    }

    #[test]
    fn sets_document_attributes_revision_with_date() {
        let mut parser = Parser::default();
        let _result = crate::document::RevisionLine::parse(
            Span::new("v1.2.3, 2023-01-15"),
            &mut parser,
            |_| false,
        );

        assert_eq!(parser.attribute_value("revnumber").as_str(), Some("1.2.3"));

        assert_eq!(
            parser.attribute_value("revdate").as_str(),
            Some("2023-01-15")
        );

        assert_eq!(parser.attribute_value("revremark").as_str(), None);
    }

    #[test]
    fn sets_document_attributes_revision_with_remark_only() {
        let mut parser = Parser::default();
        let _result = crate::document::RevisionLine::parse(
            Span::new("v1.2.3: A great release"),
            &mut parser,
            |_| false,
        );

        assert_eq!(parser.attribute_value("revnumber").as_str(), Some("1.2.3"));

        assert_eq!(parser.attribute_value("revdate").as_str(), None);

        assert_eq!(
            parser.attribute_value("revremark").as_str(),
            Some("A great release")
        );
    }

    #[test]
    fn sets_document_attributes_with_whitespace_handling() {
        let mut parser = Parser::default();
        let _result = crate::document::RevisionLine::parse(
            Span::new("  v1.0.0  ,   Jan 1, 2023   :   Initial release  "),
            &mut parser,
            |_| false,
        );

        assert_eq!(parser.attribute_value("revnumber").as_str(), Some("1.0.0"));

        assert_eq!(
            parser.attribute_value("revdate").as_str(),
            Some("Jan 1, 2023")
        );

        assert_eq!(
            parser.attribute_value("revremark").as_str(),
            Some("Initial release")
        );
    }

    #[test]
    fn sets_document_attributes_with_prefix_stripping() {
        let mut parser = Parser::default();
        let _result = crate::document::RevisionLine::parse(
            Span::new("abc123def, 2023-01-01"),
            &mut parser,
            |_| false,
        );

        assert_eq!(parser.attribute_value("revnumber").as_str(), Some("123def"));

        assert_eq!(
            parser.attribute_value("revdate").as_str(),
            Some("2023-01-01")
        );

        assert_eq!(parser.attribute_value("revremark").as_str(), None);
    }

    #[test]
    fn sets_document_attributes_complex_version() {
        let mut parser = Parser::default();
        let _result =
            crate::document::RevisionLine::parse(Span::new("v1.2.3-beta.1"), &mut parser, |_| {
                false
            });

        assert_eq!(
            parser.attribute_value("revnumber").as_str(),
            Some("1.2.3-beta.1")
        );

        assert_eq!(parser.attribute_value("revdate").as_str(), None);
        assert_eq!(parser.attribute_value("revremark").as_str(), None);
    }

    #[test]
    fn sets_document_attributes_empty_date_between_comma_and_colon() {
        // Regression test for https://github.com/asciidoc-rs/asciidoc-parser/issues/1125:
        // a revision line with a revision number and remark, but an empty date
        // field between the two commas, must leave `revdate` unset rather than
        // setting it to an empty string.
        let mut parser = Parser::default();
        let _result =
            crate::document::RevisionLine::parse(Span::new("v1.0.0,:remark"), &mut parser, |_| {
                false
            });

        assert_eq!(parser.attribute_value("revnumber").as_str(), Some("1.0.0"));

        assert_eq!(parser.attribute_value("revdate").as_str(), None);

        assert_eq!(parser.attribute_value("revremark").as_str(), Some("remark"));
    }

    #[test]
    fn leaves_attributes_that_keep_names() {
        let mut parser = Parser::default();
        let result = crate::document::RevisionLine::parse(
            Span::new("v2.1.0, 2023-12-25: Christmas release"),
            &mut parser,
            |name| name != "revdate",
        );

        // The line reports all three components all the same.
        assert_eq!(result.revnumber(), Some("2.1.0"));
        assert_eq!(result.revdate(), "2023-12-25");
        assert_eq!(result.revremark(), Some("Christmas release"));

        assert_eq!(parser.attribute_value("revnumber").as_str(), None);

        assert_eq!(
            parser.attribute_value("revdate").as_str(),
            Some("2023-12-25")
        );

        assert_eq!(parser.attribute_value("revremark").as_str(), None);
    }

    mod missing_attribute_spans {
        #![allow(clippy::panic)]

        use crate::tests::prelude::*;

        #[test]
        fn missing_attribute_warnings_preserve_document_relative_spans() {
            let mut parser = Parser::default().with_intrinsic_attribute(
                "attribute-missing",
                "warn",
                ModificationContext::ApiOrDocumentBody,
            );
            let doc = parser.parse("= Café\nAuthor\nv{rev}, Café {date}: Café {remark}");
            let warnings: Vec<_> = doc.warnings().collect();

            let [w0, w1, w2] = warnings.as_slice() else {
                panic!("expected 3 warnings, got {warnings:?}");
            };

            assert_eq!(
                w0.kind,
                WarningKind::SkippingReferenceToMissingAttribute {
                    name: "rev".to_string()
                },
            );
            assert_eq!(
                w0.location,
                Span {
                    data: "{rev}",
                    line: 3,
                    col: 2,
                    offset: 16,
                },
            );
            assert_eq!(
                w1.kind,
                WarningKind::SkippingReferenceToMissingAttribute {
                    name: "date".to_string()
                },
            );
            assert_eq!(
                w1.location,
                Span {
                    data: "{date}",
                    line: 3,
                    col: 14,
                    offset: 29,
                },
            );
            assert_eq!(
                w2.kind,
                WarningKind::SkippingReferenceToMissingAttribute {
                    name: "remark".to_string()
                },
            );
            assert_eq!(
                w2.location,
                Span {
                    data: "{remark}",
                    line: 3,
                    col: 27,
                    offset: 43,
                },
            );
        }

        #[test]
        fn date_only_revision_line_missing_attribute_preserves_document_relative_span() {
            let mut parser = Parser::default().with_intrinsic_attribute(
                "attribute-missing",
                "warn",
                ModificationContext::ApiOrDocumentBody,
            );
            let doc = parser.parse("= Café\nAuthor\nCafé {date}");
            let warnings: Vec<_> = doc.warnings().collect();

            let [warning] = warnings.as_slice() else {
                panic!("expected 1 warning, got {warnings:?}");
            };

            assert_eq!(
                warning.kind,
                WarningKind::SkippingReferenceToMissingAttribute {
                    name: "date".to_string()
                },
            );
            assert_eq!(
                warning.location,
                Span {
                    data: "{date}",
                    line: 3,
                    col: 6,
                    offset: 21,
                },
            );
        }
    }
}
