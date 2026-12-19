//! Resolution of a source block's style, language, and line numbering, as
//! Asciidoctor's `Parser.next_block` performs it for listing, source, and
//! fenced code blocks.
//!
//! Asciidoctor decides a source block's `language` and `linenums` once, while
//! parsing, and records each as a named attribute. This module does the same,
//! so a reader takes both from the named attribute alone and never needs to
//! reimplement Asciidoctor's precedence between positional entries, options,
//! and document attributes.

use crate::{Parser, Span, attributes::Attrlist, document::InterpretedValue, strings::CowStr};

/// Return the value of the `source-language` document attribute, or `None`
/// when it is not set. An attribute set with no value yields an empty
/// language, which Asciidoctor (where an empty string is truthy) still applies.
fn document_source_language(parser: &Parser) -> Option<String> {
    match &*parser.attribute_value("source-language") {
        InterpretedValue::Value(value) => Some(value.clone()),
        InterpretedValue::Set => Some(String::new()),
        InterpretedValue::Unset => None,
    }
}

/// Return whether the `source-linenums-option` document attribute is set (to
/// any value, including an empty one, which Asciidoctor treats as truthy).
fn document_source_linenums_option(parser: &Parser) -> bool {
    !matches!(
        &*parser.attribute_value("source-linenums-option"),
        InterpretedValue::Unset
    )
}

/// Resolve a source block's `linenums` attribute, as Asciidoctor does once it
/// has rekeyed the block's positional attributes:
///
/// * a `[source]` block or a promoted listing block (`rekey_third_positional`)
///   takes the value of its third positional attribute
///   (`[source,ruby,linenums]` or `[,ruby,linenums]`), which overwrites any
///   named `linenums`; then
/// * a block with no `linenums` of its own gets an empty `linenums` when it has
///   the `linenums` option (`[source%linenums]`) or when the
///   `source-linenums-option` document attribute is set.
fn with_resolved_linenums<'src>(
    attrlist: Attrlist<'src>,
    rekey_third_positional: bool,
    parser: &Parser,
) -> Attrlist<'src> {
    if rekey_third_positional
        && let Some(linenums) = attrlist.nth_attribute(3).map(|a| a.value().to_owned())
    {
        return attrlist.with_linenums(linenums.into());
    }

    if attrlist.named_attribute("linenums").is_none()
        && (attrlist.has_option("linenums") || document_source_linenums_option(parser))
    {
        attrlist.with_linenums(CowStr::from(""))
    } else {
        attrlist
    }
}

/// Resolve the attribute list of a block already styled `source` (a
/// `[source]` listing block, open block, or paragraph).
///
/// As Asciidoctor rekeys such a block's attributes as `[nil, 'language',
/// 'linenums']`, a second positional attribute becomes the named `language`
/// (overwriting any `language=` entry) and a third the named `linenums`. A
/// block with no language of its own (neither a named `language` attribute nor
/// a second positional attribute) takes its language from the `source-language`
/// document attribute. Its `linenums` is then resolved by
/// [`with_resolved_linenums`].
pub(crate) fn source_block_attrlist<'src>(
    attrlist: Attrlist<'src>,
    parser: &Parser,
) -> Attrlist<'src> {
    let language = attrlist
        .nth_attribute(2)
        .map(|a| a.value().to_owned())
        .or_else(|| {
            if attrlist.named_attribute("language").is_some() {
                None
            } else {
                document_source_language(parser)
            }
        });

    let attrlist = match language {
        Some(language) => attrlist.with_language(language.into()),
        None => attrlist,
    };

    with_resolved_linenums(attrlist, true, parser)
}

/// Resolve the attribute list of a listing block (`----`) that has no
/// explicit block style.
///
/// Such a block is promoted to a source block when it has a language: its
/// second positional attribute (`[,ruby]`) or, failing that, the
/// `source-language` document attribute. A promoted block's style becomes
/// `source` and its `language` the resolved language; its third positional
/// attribute (`[,ruby,linenums]`) becomes its `linenums`, which is resolved by
/// [`with_resolved_linenums`]. Returns `None` when the block is not promoted.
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

    let attrlist = attrlist.with_source_style().with_language(language.into());
    Some(with_resolved_linenums(attrlist, true, parser))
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
        attrlist.with_linenums(CowStr::from(""))
    } else {
        attrlist
    }
}

/// Resolve the `linenums` attribute of a fenced code block's attribute list (as
/// [`fenced_code_attrlist`] returns it). A fence's attribute list is never
/// rekeyed, so only a named `linenums`, the `linenums` option, and the
/// `source-linenums-option` document attribute apply.
pub(crate) fn fenced_code_linenums<'src>(
    attrlist: Attrlist<'src>,
    parser: &Parser,
) -> Attrlist<'src> {
    with_resolved_linenums(attrlist, false, parser)
}
