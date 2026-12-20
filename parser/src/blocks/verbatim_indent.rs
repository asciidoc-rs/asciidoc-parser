//! Block-indent normalization and tab expansion for the content of verbatim
//! blocks (the `indent`, `source-indent`, and `tabsize` attributes).

use crate::{
    Parser,
    attributes::Attrlist,
    document::InterpretedValue,
    parser::preprocessor::{clamp_width, expand_tabs, parse_width},
    warnings::WarningKind,
};

/// The leading characters Ruby's `String#lstrip` removes, which Asciidoctor
/// uses to measure a line's indent.
const LEADING_WHITESPACE: &[char] = &[' ', '\t', '\n', '\u{0B}', '\u{0C}', '\r'];

/// Adjust the content of a verbatim block per the block's `indent` and
/// `tabsize` attributes, as Asciidoctor's `Parser.adjust_indentation!` does
/// when it builds a verbatim block.
///
/// `is_source` reports whether the block is a source block; only a source
/// block falls back to the `source-indent` document attribute when it has no
/// `indent` attribute of its own. `tabsize` is read from the block's
/// attribute list, falling back to the document attribute.
///
/// Returns `None` when neither adjustment applies, so the caller can keep the
/// content as it is. Otherwise returns the adjusted text along with an
/// [`IndentWidthClamped`] warning for each width that exceeded the cap and was
/// actually used.
///
/// [`IndentWidthClamped`]: WarningKind::IndentWidthClamped
pub(crate) fn adjust_verbatim_indentation(
    text: &str,
    attrlist: Option<&Attrlist<'_>>,
    is_source: bool,
    parser: &Parser,
) -> Option<(String, Vec<WarningKind>)> {
    let block_attr = |name: &str| {
        attrlist
            .and_then(|a| a.named_attribute(name))
            .map(|a| parse_width(a.value()))
    };

    let doc_attr = |name: &str| match &*parser.attribute_value(name) {
        InterpretedValue::Value(v) => Some(parse_width(v)),
        InterpretedValue::Set => Some(0),
        InterpretedValue::Unset => None,
    };

    // As in Asciidoctor, a non-numeric value yields 0 (strip the block indent)
    // and a negative value disables indentation normalization.
    let indent = block_attr("indent").or_else(|| {
        if is_source {
            doc_attr("source-indent")
        } else {
            None
        }
    });

    let tab_size = block_attr("tabsize")
        .or_else(|| doc_attr("tabsize"))
        .unwrap_or(0);

    let expand = tab_size > 0 && text.contains('\t');
    let indent = indent.filter(|i| *i >= 0);
    if !expand && indent.is_none() {
        return None;
    }

    let mut clamped = vec![];

    let mut lines: Vec<String> = text.split('\n').map(str::to_string).collect();

    if expand {
        let tab_size = clamp_width("tabsize", tab_size, &mut clamped);
        for line in lines.iter_mut() {
            *line = expand_tabs(line, tab_size);
        }
    }

    if let Some(indent) = indent {
        let indent = clamp_width("indent", indent, &mut clamped);
        set_block_indent(&mut lines, indent);
    }

    Some((lines.join("\n"), clamped))
}

/// Remove the common block indent from `lines`, then indent each non-empty
/// line by `indent` spaces.
///
/// This follows Asciidoctor's `Parser.adjust_indentation!`, which serves both
/// a verbatim block's `indent` attribute and the include directive's: a line's
/// indent is measured with Ruby's `lstrip`, so tabs count toward it, and when
/// any non-empty line is flush left there is no block indent to remove, but a
/// positive `indent` is still prepended to every non-empty line.
pub(crate) fn set_block_indent(lines: &mut [String], indent: usize) {
    // This crate keeps a CRLF line ending's carriage return in verbatim
    // content; a line holding nothing else is still an empty line.
    let is_empty = |line: &str| line.strip_suffix('\r').unwrap_or(line).is_empty();

    // The block indent is the smallest indent among the non-empty lines, or
    // zero if any of them is flush left (or there are none).
    let block_indent = lines
        .iter()
        .filter(|l| !is_empty(l))
        .map(|l| l.len() - l.trim_start_matches(LEADING_WHITESPACE).len())
        .min()
        .unwrap_or(0);

    let padding = " ".repeat(indent);
    for line in lines.iter_mut() {
        if is_empty(line) {
            continue;
        }

        // The block indent is made of single-byte characters and no wider
        // than this line's own indent, so it ends on a character boundary.
        let stripped = line.get(block_indent..).unwrap_or_default();
        *line = format!("{padding}{stripped}");
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use pretty_assertions_sorted::assert_eq;

    use crate::{
        Parser,
        attributes::Attrlist,
        blocks::verbatim_indent::adjust_verbatim_indentation,
        parser::{ModificationContext, preprocessor::MAX_INDENT_WIDTH},
        warnings::WarningKind,
    };

    fn attrlist(source: &str) -> Attrlist<'_> {
        Attrlist::parse(
            crate::Span::new(source),
            &Parser::default(),
            crate::attributes::AttrlistContext::Block,
        )
        .item
        .item
    }

    #[test]
    fn no_attributes_is_a_no_op() {
        let parser = Parser::default();
        assert!(adjust_verbatim_indentation("    a\n\tb", None, true, &parser).is_none());
    }

    #[test]
    fn negative_indent_without_tabs_is_a_no_op() {
        let parser = Parser::default();
        let attrlist = attrlist("indent=-1");
        assert!(adjust_verbatim_indentation("    a", Some(&attrlist), false, &parser).is_none());
    }

    #[test]
    fn indent_zero_strips_block_indent() {
        let parser = Parser::default();
        let attrlist = attrlist("indent=0");
        let (text, warnings) =
            adjust_verbatim_indentation("    a\n\n      b", Some(&attrlist), false, &parser)
                .unwrap();
        assert_eq!(text, "a\n\n  b");
        assert!(warnings.is_empty());
    }

    #[test]
    fn non_numeric_indent_strips_block_indent() {
        let parser = Parser::default();
        let attrlist = attrlist("indent=abc");
        let (text, _) =
            adjust_verbatim_indentation("  a\n    b", Some(&attrlist), false, &parser).unwrap();
        assert_eq!(text, "a\n  b");
    }

    #[test]
    fn indent_is_added_to_flush_left_lines() {
        let parser = Parser::default();
        let attrlist = attrlist("indent=2");
        let (text, _) =
            adjust_verbatim_indentation("a\n  b\n\nc", Some(&attrlist), false, &parser).unwrap();
        assert_eq!(text, "  a\n    b\n\n  c");
    }

    #[test]
    fn crlf_empty_lines_are_empty() {
        let parser = Parser::default();
        let attrlist = attrlist("indent=1");
        let (text, _) =
            adjust_verbatim_indentation("  a\r\n\r\n    b\r", Some(&attrlist), false, &parser)
                .unwrap();
        assert_eq!(text, " a\r\n\r\n   b\r");
    }

    #[test]
    fn tabs_count_toward_block_indent_without_tabsize() {
        let parser = Parser::default();
        let attrlist = attrlist("indent=0");
        let (text, _) =
            adjust_verbatim_indentation("\ta\n\t\tb", Some(&attrlist), false, &parser).unwrap();
        assert_eq!(text, "a\n\tb");
    }

    #[test]
    fn block_tabsize_expands_tabs() {
        let parser = Parser::default();
        let attrlist = attrlist("tabsize=4");
        let (text, warnings) =
            adjust_verbatim_indentation("\ta\nab\tc", Some(&attrlist), false, &parser).unwrap();
        assert_eq!(text, "    a\nab  c");
        assert!(warnings.is_empty());
    }

    #[test]
    fn document_tabsize_expands_tabs_then_indent_applies() {
        let parser = Parser::default().with_intrinsic_attribute(
            "tabsize",
            "2",
            ModificationContext::Anywhere,
        );
        let attrlist = attrlist("indent=0");
        let (text, _) =
            adjust_verbatim_indentation("\ta\n\t\tb", Some(&attrlist), false, &parser).unwrap();
        assert_eq!(text, "a\n  b");
    }

    #[test]
    fn tabsize_without_tabs_is_a_no_op() {
        let parser = Parser::default();
        let attrlist = attrlist("tabsize=4");
        assert!(adjust_verbatim_indentation("  a", Some(&attrlist), false, &parser).is_none());
    }

    #[test]
    fn source_indent_applies_only_to_source_blocks() {
        let parser = Parser::default().with_intrinsic_attribute(
            "source-indent",
            "1",
            ModificationContext::Anywhere,
        );

        let (text, _) = adjust_verbatim_indentation("    a\n      b", None, true, &parser).unwrap();
        assert_eq!(text, " a\n   b");

        assert!(adjust_verbatim_indentation("    a", None, false, &parser).is_none());
    }

    #[test]
    fn block_indent_overrides_source_indent() {
        let parser = Parser::default().with_intrinsic_attribute(
            "source-indent",
            "1",
            ModificationContext::Anywhere,
        );
        let attrlist = attrlist("indent=-1");
        assert!(adjust_verbatim_indentation("    a", Some(&attrlist), true, &parser).is_none());
    }

    #[test]
    fn empty_source_indent_strips_block_indent() {
        let parser = Parser::default().with_intrinsic_attribute(
            "source-indent",
            "",
            ModificationContext::Anywhere,
        );
        let (text, _) = adjust_verbatim_indentation("  a", None, true, &parser).unwrap();
        assert_eq!(text, "a");
    }

    #[test]
    fn source_indent_set_without_value_strips_block_indent() {
        // An API-set boolean attribute has no value, which `String#to_i` would
        // read as 0.
        let parser = Parser::default().with_intrinsic_attribute_bool(
            "source-indent",
            true,
            ModificationContext::Anywhere,
        );
        let (text, _) = adjust_verbatim_indentation("  a", None, true, &parser).unwrap();
        assert_eq!(text, "a");
    }

    #[test]
    fn huge_indent_is_clamped() {
        let parser = Parser::default();
        let attrlist = attrlist("indent=4611686018427387904");
        let (text, warnings) =
            adjust_verbatim_indentation("  a", Some(&attrlist), false, &parser).unwrap();
        assert_eq!(text, format!("{}a", " ".repeat(MAX_INDENT_WIDTH)));
        assert_eq!(
            warnings,
            vec![WarningKind::IndentWidthClamped {
                attribute: "indent".to_string(),
                maximum: MAX_INDENT_WIDTH
            }]
        );
    }

    #[test]
    fn huge_tabsize_is_clamped() {
        let parser = Parser::default();
        let attrlist = attrlist("tabsize=4611686018427387904");
        let (text, warnings) =
            adjust_verbatim_indentation("\ta", Some(&attrlist), false, &parser).unwrap();
        assert_eq!(text, format!("{}a", " ".repeat(MAX_INDENT_WIDTH)));
        assert_eq!(
            warnings,
            vec![WarningKind::IndentWidthClamped {
                attribute: "tabsize".to_string(),
                maximum: MAX_INDENT_WIDTH
            }]
        );
    }
}
