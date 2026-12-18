//! Resolution of a source block's style and language from the
//! `source-language` document attribute, as Asciidoctor's `Parser.next_block`
//! performs it for listing, source, and fenced code blocks.

use crate::{Parser, Span, attributes::Attrlist, document::InterpretedValue, strings::CowStr};

/// Return the value of the `source-language` document attribute, or `None`
/// when it is not set. An attribute set with no value yields an empty
/// language, which Asciidoctor (where an empty string is truthy) still applies.
fn document_source_language(parser: &Parser) -> Option<String> {
    match parser.attribute_value("source-language") {
        InterpretedValue::Value(value) => Some(value),
        InterpretedValue::Set => Some(String::new()),
        InterpretedValue::Unset => None,
    }
}

/// Resolve the attribute list of a block already styled `source` (a
/// `[source]` listing block, open block, or paragraph): a block with no
/// language of its own (neither a named `language` attribute nor a second
/// positional attribute) takes its language from the `source-language`
/// document attribute.
pub(crate) fn source_block_attrlist<'src>(
    attrlist: Attrlist<'src>,
    parser: &Parser,
) -> Attrlist<'src> {
    if attrlist
        .named_or_positional_attribute("language", 2)
        .is_some()
    {
        return attrlist;
    }

    match document_source_language(parser) {
        Some(language) => attrlist.with_language(language.into()),
        None => attrlist,
    }
}

/// Resolve the attribute list of a listing block (`----`) that has no
/// explicit block style.
///
/// Such a block is promoted to a source block when it has a language: its
/// second positional attribute (`[,ruby]`) or, failing that, the
/// `source-language` document attribute. A promoted block's style becomes
/// `source` and its `language` the resolved language. Returns `None` when the
/// block is not promoted.
pub(crate) fn promoted_listing_attrlist<'src>(
    attrlist: Option<&Attrlist<'src>>,
    empty_source: Span<'src>,
    parser: &Parser,
) -> Option<Attrlist<'src>> {
    let language = attrlist
        .and_then(|a| a.nth_attribute(2))
        .map(|a| a.value().to_string())
        .or_else(|| document_source_language(parser))?;

    let attrlist = attrlist
        .cloned()
        .unwrap_or_else(|| Attrlist::empty(empty_source));

    Some(attrlist.with_source_style().with_language(language.into()))
}

/// Resolve the attribute list of a fenced code block (`` ``` ``), which is
/// always a source block. Its language is the one declared on the opening
/// fence or, failing that, the `source-language` document attribute.
///
/// `fence_linenums` is whether the fence's info string requests line numbers
/// (`` ```ruby,numbered ``); the list then gets an empty named `linenums`
/// attribute, as Asciidoctor assigns `attributes['linenums'] = ''`.
///
/// `empty_source` is the (zero-length) span a list synthesized for a fence
/// with no attribute list of its own is anchored to.
pub(crate) fn fenced_code_attrlist<'src>(
    attrlist: Option<&Attrlist<'src>>,
    fence_language: Option<Span<'src>>,
    fence_linenums: bool,
    empty_source: Span<'src>,
    parser: &Parser,
) -> Attrlist<'src> {
    let attrlist = match (attrlist, fence_language) {
        // A fence with a language and no attribute list keeps the simple
        // `[source,<language>]` shape it has always had.
        (None, Some(language)) => Attrlist::source_with_language(language),

        (attrlist, fence_language) => {
            let attrlist = attrlist
                .cloned()
                .unwrap_or_else(|| Attrlist::empty(empty_source))
                .with_source_style();

            let language = fence_language
                .map(|language| CowStr::from(language.data()))
                .or_else(|| document_source_language(parser).map(CowStr::from));

            match language {
                Some(language) => attrlist.with_language(language),
                None => attrlist,
            }
        }
    };

    if fence_linenums {
        attrlist.with_linenums()
    } else {
        attrlist
    }
}
