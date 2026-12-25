//! Generic block captioning and numbering.
//!
//! Some block contexts are *captionable*: when such a block has a title, it is
//! given a caption that prepends a label and an automatically incremented
//! number to that title (e.g. an example block titled "Onomatopoeia" renders
//! "Example 1. Onomatopoeia"). This mirrors Asciidoctor, where the behavior is
//! granted not by a dedicated block type but by the block's context appearing
//! in a lookup table that maps it to the document attribute supplying its
//! label.
//!
//! The caption and the bare number are computed once, during parsing, and
//! stored as first-class members of the block (see [`IsBlock::caption`] and
//! [`IsBlock::number`]); the converter simply concatenates the caption prefix
//! and the title. Numbers are assigned in document order as blocks finish
//! parsing, so a nested captioned block is numbered before its container.
//!
//! [`IsBlock::caption`]: crate::blocks::IsBlock::caption
//! [`IsBlock::number`]: crate::blocks::IsBlock::number

use crate::{
    Parser,
    attributes::Attrlist,
    blocks::{AdmonitionVariant, context_accepts_style, is_built_in_context},
    document::InterpretedValue,
};

/// Maps a block context to the document attribute that supplies its caption
/// label, or `None` if the context is not captionable.
///
/// This mirrors Asciidoctor's `CAPTION_ATTRIBUTE_NAMES`. The label attribute
/// for each context defaults to a locale-specific value (e.g. `example-caption`
/// defaults to "Example", `table-caption` to "Table"); unsetting it disables
/// numbering for that context.
pub(crate) fn caption_attribute_name(context: &str) -> Option<&'static str> {
    match context {
        "example" => Some("example-caption"),
        "figure" => Some("figure-caption"),
        "listing" => Some("listing-caption"),
        "table" => Some("table-caption"),
        _ => None,
    }
}

/// The caption prefix and bare number assigned to a block.
///
/// The `prefix` is the text prepended to the block's title (e.g. `"Example 1.
/// "`, including the trailing separator and space). The `number` is the bare
/// counter value (e.g. `1`); it is `None` when an explicit caption override is
/// in effect (overrides are not numbered) and also when an auto-numbered
/// block's context counter holds a non-integer value (see [`Caption::number`]).
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(crate) struct Caption {
    /// The caption prefix prepended to the title (e.g. `"Example 1. "`).
    pub(crate) prefix: String,

    /// The bare counter value, or `None` when the block is not numbered.
    ///
    /// This is `None` for an explicit (unnumbered) caption override. Because a
    /// context's caption number is the document attribute `<context>-number`
    /// (shared with `{counter:<context>-number}`), it is *also* `None` for an
    /// auto-numbered block when that attribute has been set to a non-integer
    /// value (e.g. `:table-number: A`): the prefix still shows the value, but
    /// there is no bare integer to expose here.
    pub(crate) number: Option<usize>,
}

/// Computes the caption for a block from its raw context and attribute list.
///
/// This is the entry point used while parsing a block. It resolves the
/// captioning context (a block style naming a built-in context, such as
/// `[example]` over an open block, takes precedence over the raw context —
/// mirroring [`resolved_context`]) and the explicit caption override, then
/// delegates to [`assign_caption`]:
///
/// * a `[caption=...]` attribute supplies a verbatim, unnumbered override;
/// * a collapsible example has its caption suppressed (kept unnumbered),
///   exactly as Asciidoctor's parser does.
///
/// [`resolved_context`]: crate::blocks::IsBlock::resolved_context
pub(crate) fn assign_block_caption(
    parser: &mut Parser,
    raw_context: &str,
    attrlist: Option<&Attrlist<'_>>,
    has_title: bool,
) -> Option<Caption> {
    let style = attrlist
        .and_then(|attrlist| attrlist.block_style())
        .filter(|style| context_accepts_style(raw_context, style));

    // An admonition style masquerades over an example block. The result isn't
    // an example, so it must not consume that context's counter.
    if raw_context == "example" && style.and_then(AdmonitionVariant::from_style).is_some() {
        return None;
    }

    let resolved_context = match style {
        Some(style) if is_built_in_context(style) => style,

        // The `source` style is not a context name, but it makes a paragraph
        // or a literal block a listing block (see `resolved_context`), so the
        // block is captioned and numbered as a listing. Over any other
        // delimiter Asciidoctor does not accept the style, and the block keeps
        // its own context (and caption).
        Some("source") if matches!(raw_context, "paragraph" | "literal") => "listing",

        _ => raw_context,
    };

    let explicit_caption =
        if let Some(caption) = attrlist.and_then(|attrlist| attrlist.named_attribute("caption")) {
            Some(caption.value().to_string())
        } else if resolved_context == "example"
            && attrlist.is_some_and(|attrlist| attrlist.has_option("collapsible"))
        {
            Some(String::new())
        } else {
            None
        };

    assign_caption(
        parser,
        resolved_context,
        has_title,
        explicit_caption.as_deref(),
    )
}

/// Computes the caption for a block, following Asciidoctor's `assign_caption`.
///
/// Returns `None` (no caption, no number) when:
/// * the block has no title (`has_title` is `false`) — untitled blocks are
///   never captioned or counted;
/// * an explicit caption override is present but empty (e.g. `[caption=]`, or a
///   collapsible example whose caption is suppressed);
/// * a document-wide `caption` attribute is present but empty (bare `:caption:`
///   or `:caption:` with an empty value); or
/// * the context is not captionable, or its caption attribute is unset or
///   empty.
///
/// An empty caption attribute (`:table-caption:`) is where this deliberately
/// differs from Asciidoctor, which keeps the number and leaves a stray space in
/// front of it (`" 1. "`).
///
/// When a non-empty explicit `caption` override is supplied (from a
/// `[caption=]` attribute) — or a non-empty document-wide `caption` attribute
/// is present — that value is used verbatim as the prefix, with **no** number
/// assigned. Otherwise the label comes from the context's caption attribute and
/// the document-wide counter for that context is incremented, producing a
/// `"<label> <n>. "` prefix.
pub(crate) fn assign_caption(
    parser: &mut Parser,
    context: &str,
    has_title: bool,
    explicit_caption: Option<&str>,
) -> Option<Caption> {
    // An untitled block is never captioned or counted. Likewise, captioning
    // applies only to captionable contexts: this gate matches Asciidoctor,
    // where `assign_caption` is only invoked when the block's context is a
    // key in `CAPTION_ATTRIBUTE_NAMES`, so an override such as a
    // document-wide `caption` attribute never leaks onto, say, an ordinary
    // titled paragraph.
    if !has_title {
        return None;
    }
    let attr_name = caption_attribute_name(context)?;

    // An explicit caption override (from `[caption=...]`) wins and is never
    // numbered. An explicitly empty override suppresses the caption entirely
    // (this is how a collapsible example is kept unnumbered).
    if let Some(value) = explicit_caption {
        return if value.is_empty() {
            None
        } else {
            Some(Caption {
                prefix: value.to_string(),
                number: None,
            })
        };
    }

    // A *present* document-wide `caption` attribute overrides the per-context
    // label and likewise skips the counter, mirroring Asciidoctor, which treats
    // the attribute as present-or-not (an empty string is truthy in Ruby). A
    // non-empty value is used verbatim as the prefix; an empty one (bare
    // `:caption:`, resolving to `Set`, or `:caption:` with an empty value,
    // resolving to `Value("")`) suppresses the caption entirely — exactly like
    // an empty `[caption=]` override. Only a truly unset (`:caption!:`) or
    // absent attribute falls through to auto-numbering.
    match &*parser.attribute_value("caption") {
        InterpretedValue::Value(value) if !value.is_empty() => {
            return Some(Caption {
                prefix: value.clone(),
                number: None,
            });
        }

        InterpretedValue::Value(_) | InterpretedValue::Set => {
            return None;
        }

        InterpretedValue::Unset => {}
    }

    // Otherwise build "<label> <n>. " from the context's caption attribute,
    // consuming the next value of that context's document-wide counter. When
    // the caption attribute is unset, the block keeps its title but receives
    // no caption and no number. An empty one is deliberately read the same
    // way (see this function's doc comment).
    match &*parser.attribute_value(attr_name) {
        InterpretedValue::Value(label) if !label.is_empty() => {
            // The caption number is the counter named `<context>-number`,
            // shared with any `{counter:<context>-number}`
            // reference in the document. A captioning counter
            // advances (and stays readable as) its attribute even
            // when locked, mirroring Asciidoctor's
            // `increment_and_store_counter`.
            let value = parser.counter_for_caption(&format!("{context}-number"), None);
            let prefix = format!("{label} {value}. ");
            Some(Caption {
                prefix,
                number: value.parse::<usize>().ok(),
            })
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used)]
    #![allow(clippy::unwrap_used)]

    use crate::{blocks::IsBlock, tests::prelude::*};

    /// Returns the (caption, number) of the first nested block in `input`.
    fn first_block_caption(input: &str) -> (Option<String>, Option<usize>) {
        let doc = Parser::default().parse(input);
        let block = doc.child_blocks().next().expect("expected a block");
        (block.caption().map(str::to_string), block.number())
    }

    #[test]
    fn caption_attribute_name_lookup() {
        assert_eq!(
            super::caption_attribute_name("example"),
            Some("example-caption")
        );
        assert_eq!(
            super::caption_attribute_name("figure"),
            Some("figure-caption")
        );
        assert_eq!(
            super::caption_attribute_name("listing"),
            Some("listing-caption")
        );
        assert_eq!(
            super::caption_attribute_name("table"),
            Some("table-caption")
        );
        assert_eq!(super::caption_attribute_name("sidebar"), None);
        assert_eq!(super::caption_attribute_name("paragraph"), None);
    }

    #[test]
    fn untitled_block_is_not_captioned() {
        assert_eq!(first_block_caption("====\nbody.\n===="), (None, None));
    }

    #[test]
    fn titled_example_is_numbered_by_default() {
        assert_eq!(
            first_block_caption(".Title\n====\nbody.\n===="),
            (Some("Example 1. ".to_string()), Some(1))
        );
    }

    #[test]
    fn counter_is_per_context_and_document_wide() {
        // Two titled examples share one sequence; an untitled example between
        // them consumes no number.
        let doc =
            Parser::default().parse(".One\n====\na\n====\n\n====\nb\n====\n\n.Two\n====\nc\n====");
        let numbers: Vec<_> = doc.child_blocks().map(|b| b.number()).collect();
        assert_eq!(numbers, vec![Some(1), None, Some(2)]);
    }

    #[test]
    fn custom_label_from_caption_attribute() {
        assert_eq!(
            first_block_caption(":example-caption: Exhibit\n\n.Title\n====\nbody.\n===="),
            (Some("Exhibit 1. ".to_string()), Some(1))
        );
    }

    #[test]
    fn unset_caption_attribute_disables_numbering() {
        assert_eq!(
            first_block_caption(":!example-caption:\n\n.Title\n====\nbody.\n===="),
            (None, None)
        );
    }

    #[test]
    fn an_empty_caption_attribute_is_deliberately_read_as_unset() {
        // Asciidoctor gives ` 1. ` for the empty label, with a stray space, and
        // no caption only for the unset one.
        for (name, block) in [
            ("example", "====\nbody.\n===="),
            ("figure", "image::a.png[]"),
            ("listing", "----\ncode\n----"),
            ("table", "|===\n|a\n|==="),
        ] {
            for entry in [
                format!(":{name}-caption:"),
                format!(":{name}-caption: {{empty}}"),
                format!(":{name}-caption!:"),
            ] {
                assert_eq!(
                    first_block_caption(&format!("{entry}\n\n.Title\n{block}")),
                    (None, None),
                    "{entry}"
                );
            }
        }

        // The block takes no number, so a reference shows its title, and the
        // next block with a label is the first.
        assert_eq!(
            rendered_paragraphs(&Parser::default().parse(concat!(
                ":xrefstyle: full\n:figure-caption:\n\n",
                "[#f]\n.Title\nimage::a.png[]\n\n",
                "See <<f>>. {counter:figure-number}",
            ))),
            vec!["See <a href=\"#f\">Title</a>. 1".to_string()]
        );
    }

    #[test]
    fn explicit_caption_attribute_is_verbatim_and_unnumbered() {
        assert_eq!(
            first_block_caption("[caption=\"Sample: \"]\n.Title\n====\nbody.\n===="),
            (Some("Sample: ".to_string()), None)
        );
    }

    #[test]
    fn empty_explicit_caption_suppresses_caption() {
        assert_eq!(
            first_block_caption("[caption=]\n.Title\n====\nbody.\n===="),
            (None, None)
        );
    }

    #[test]
    fn document_caption_attribute_overrides_label() {
        // A document-wide `caption` attribute supplies a verbatim, unnumbered
        // label for captionable blocks ...
        assert_eq!(
            first_block_caption(":caption: Sample\n\n.Title\n====\nbody.\n===="),
            (Some("Sample".to_string()), None)
        );

        // ... but it must not leak onto a non-captionable context such as an
        // ordinary titled paragraph.
        assert_eq!(
            first_block_caption(":caption: Sample\n\n.Title\nplain paragraph."),
            (None, None)
        );
    }

    #[test]
    fn empty_document_caption_does_not_produce_xref_signifier() {
        // A block suppressed by an empty document `caption` has no caption at
        // all, so a cross-reference to it falls back to the block title rather
        // than a "<label> <n>" signifier: the block was never numbered, so no
        // signifier must be registered for it.
        assert_eq!(
            rendered_paragraphs(&Parser::default().parse(concat!(
                ":caption:\n\n",
                "[#ex]\n.second example\n====\nbody.\n====\n\n",
                "See <<ex>>.",
            ))),
            vec![
                "body.".to_string(),
                "See <a href=\"#ex\">second example</a>.".to_string(),
            ]
        );
    }

    #[test]
    fn empty_document_caption_attribute_suppresses_caption() {
        // A *present* but empty document `caption` attribute suppresses the
        // caption entirely, matching Asciidoctor. Both the bare form (resolving
        // to `Set`) ...
        assert_eq!(
            first_block_caption(":caption:\n\n.Title\n====\nbody.\n===="),
            (None, None)
        );

        // ... and an explicitly empty value (resolving to `Value("")`) leave
        // the block with just its title and no number.
        assert_eq!(
            first_block_caption(":caption: \n\n.Title\n====\nbody.\n===="),
            (None, None)
        );
    }

    #[test]
    fn empty_document_caption_attribute_consumes_no_counter() {
        // A block suppressed by an empty document `caption` must not advance
        // the context counter: toggling `caption` on, then off, then
        // relabeling must number the surviving example blocks 1 and 2
        // (not 1 and 3). This mirrors Asciidoctor's `blocks_test.rb`
        // "automatic caption can be turned off and on and modified".
        let doc = Parser::default().parse(concat!(
            ".first example\n====\nan example\n====\n\n",
            ":caption:\n\n",
            ".second example\n====\nanother example\n====\n\n",
            ":caption!:\n:example-caption: Exhibit\n\n",
            ".third example\n====\nyet another example\n====",
        ));

        // The mid-document attribute entries also surface as (uncaptioned)
        // child blocks, so restrict this to the example blocks.
        let captions: Vec<_> = doc
            .child_blocks()
            .filter(|b| b.raw_context().as_ref() == "example")
            .map(|b| b.caption().map(str::to_string))
            .collect();

        assert_eq!(
            captions,
            vec![
                Some("Example 1. ".to_string()),
                None,
                Some("Exhibit 2. ".to_string())
            ]
        );
    }

    #[test]
    fn collapsible_example_is_unnumbered() {
        // A collapsible example suppresses its caption (and number), and does
        // not consume a counter value, so a following example is still
        // "Example 1".
        let doc = Parser::default()
            .parse("[%collapsible]\n====\nhidden\n====\n\n.Title\n====\nbody.\n====");
        let numbers: Vec<_> = doc.child_blocks().map(|b| b.number()).collect();
        assert_eq!(numbers, vec![None, Some(1)]);
    }

    #[test]
    fn listing_caption_is_unset_by_default() {
        // Unlike the other captionable contexts, `listing-caption` is not set
        // by default, so a titled listing keeps only its title.
        assert_eq!(
            first_block_caption(".Title\n----\ncode\n----"),
            (None, None)
        );
    }

    #[test]
    fn listing_block_uses_listing_caption_when_set() {
        assert_eq!(
            first_block_caption(":listing-caption: Listing\n\n.Title\n----\ncode\n----"),
            (Some("Listing 1. ".to_string()), Some(1))
        );
    }

    #[test]
    fn source_block_uses_listing_caption() {
        // A source block resolves to the `listing` context, so it is captioned
        // via `listing-caption` too.
        assert_eq!(
            first_block_caption(
                ":listing-caption: Listing\n\n.Title\n[source,ruby]\n----\nx\n----"
            ),
            (Some("Listing 1. ".to_string()), Some(1))
        );
    }

    #[test]
    fn literal_block_is_never_captioned() {
        // The `literal` context is not captionable even when titled.
        assert_eq!(
            first_block_caption(".Title\n....\ntext\n...."),
            (None, None)
        );
    }

    #[test]
    fn image_uses_figure_caption_and_number() {
        // An image is captioned under the `figure` context: its label comes
        // from `figure-caption` and its number from the `figure-number`
        // counter (both set by default).
        assert_eq!(
            first_block_caption(".Sunset\nimage::sunset.jpg[]"),
            (Some("Figure 1. ".to_string()), Some(1))
        );
    }

    #[test]
    fn image_caption_override_on_macro_wins() {
        // A `caption` attribute on the macro itself is a verbatim, unnumbered
        // override, and it takes precedence over one on the block attribute
        // list.
        assert_eq!(
            first_block_caption(
                "[caption=\"Block. \"]\n.Sunset\nimage::sunset.jpg[caption=\"Photo. \"]"
            ),
            (Some("Photo. ".to_string()), None)
        );
    }

    #[test]
    fn image_caption_override_on_block_attrlist() {
        assert_eq!(
            first_block_caption("[caption=\"Photo. \"]\n.Sunset\nimage::sunset.jpg[]"),
            (Some("Photo. ".to_string()), None)
        );
    }

    #[test]
    fn image_caption_suppressed_when_figure_caption_unset() {
        assert_eq!(
            first_block_caption(":!figure-caption:\n\n.Sunset\nimage::sunset.jpg[]"),
            (None, None)
        );
    }

    #[test]
    fn untitled_image_is_not_captioned() {
        assert_eq!(first_block_caption("image::sunset.jpg[]"), (None, None));
    }

    #[test]
    fn video_and_audio_are_not_captioned() {
        // Only images are captionable media; video and audio never are, even
        // when titled.
        assert_eq!(
            first_block_caption(".Clip\nvideo::movie.mp4[]"),
            (None, None)
        );
        assert_eq!(
            first_block_caption(".Track\naudio::sound.mp3[]"),
            (None, None)
        );
    }

    #[test]
    fn image_numbering_is_sequential() {
        let doc = Parser::default().parse(".First\nimage::a.jpg[]\n\n.Second\nimage::b.jpg[]");
        let numbers: Vec<_> = doc.child_blocks().map(|b| b.number()).collect();
        assert_eq!(numbers, vec![Some(1), Some(2)]);
    }

    #[test]
    fn image_number_is_stored_in_figure_number_attribute() {
        // The number is stored in the `figure-number` counter attribute, so a
        // later reference to it resolves to the assigned value.
        assert_eq!(
            rendered_paragraphs(
                &Parser::default().parse(".Sunset\nimage::sunset.jpg[]\n\n{figure-number}")
            ),
            vec!["1".to_string()]
        );
    }

    #[test]
    fn listing_numbering_is_sequential_when_captioned() {
        let doc = Parser::default()
            .parse(":listing-caption: Listing\n\n.First\n----\na\n----\n\n.Second\n----\nb\n----");
        let numbers: Vec<_> = doc.child_blocks().map(|b| b.number()).collect();
        assert_eq!(numbers, vec![Some(1), Some(2)]);
    }

    #[test]
    fn listing_number_is_stored_in_listing_number_attribute() {
        // The number is stored in the `listing-number` counter attribute.
        assert_eq!(
            rendered_paragraphs(
                &Parser::default().parse(
                    ":listing-caption: Listing\n\n.Out\n----\ncode\n----\n\n{listing-number}"
                )
            ),
            vec!["1".to_string()]
        );
    }

    #[test]
    fn dropped_image_does_not_consume_figure_number() {
        // Under `attribute-missing=drop-line`, an image whose target references
        // a missing attribute is dropped *before* its caption is
        // assigned, so it does not consume the `figure-number` counter:
        // the next titled image is still "Figure 1.".
        let doc = Parser::default().parse(
            ":attribute-missing: drop-line\n\n.Gone\nimage::{undefined}.jpg[]\n\n.Kept\nimage::ok.jpg[]",
        );
        let captions: Vec<_> = doc
            .child_blocks()
            .map(|b| b.caption().map(str::to_string))
            .collect();
        assert_eq!(captions, vec![Some("Figure 1. ".to_string())]);
    }

    #[test]
    fn admonition_over_example_does_not_consume_example_number() {
        // The admonition masquerades over an example block, but it isn't
        // numbered, so the first real example is still "Example 1.". (Issue
        // #1421)
        let doc = Parser::default()
            .parse(".One\n[NOTE]\n====\na\n====\n\n.Two\n====\nb\n====\n\n.Three\n====\nc\n====");
        let captions: Vec<_> = doc
            .child_blocks()
            .map(|b| (b.caption().map(str::to_string), b.number()))
            .collect();
        assert_eq!(
            captions,
            vec![
                (None, None),
                (Some("Example 1. ".to_string()), Some(1)),
                (Some("Example 2. ".to_string()), Some(2)),
            ]
        );
    }

    /// Returns the caption and title of every titled block, in document order.
    fn captioned_titles(input: &str) -> Vec<String> {
        fn collect<'a>(blocks: impl Iterator<Item = &'a crate::blocks::Block<'a>>) -> Vec<String> {
            blocks
                .flat_map(|block| {
                    let own = block
                        .title()
                        .map(|title| format!("{}{title}", block.caption().unwrap_or_default()));

                    own.into_iter().chain(collect(block.child_blocks()))
                })
                .collect()
        }

        collect(Parser::default().parse(input).child_blocks())
    }

    #[test]
    fn a_title_can_refer_to_the_number_of_its_own_block() {
        for (input, expected) in [
            (
                ".T {example-number}\n====\na\n====\n\n.T {example-number}\n====\nb\n====",
                &["Example 1. T 1", "Example 2. T 2"][..],
            ),
            (".T {figure-number}\nimage::a.png[]", &["Figure 1. T 1"]),
            (".T {table-number}\n|===\n|a\n|===", &["Table 1. T 1"]),
            (
                ":listing-caption: Listing\n\n.T {listing-number}\n----\na\n----",
                &["Listing 1. T 1"],
            ),
            // The number of a nested block comes first.
            (
                ".Outer {example-number}\n=====\n.Inner {example-number}\n====\na\n====\n=====",
                &["Example 2. Outer 2", "Example 1. Inner 1"],
            ),
            // A list item's block.
            (
                "* a\n+\n.T {example-number}\n====\na\n====",
                &["Example 1. T 1"],
            ),
        ] {
            assert_eq!(captioned_titles(input), expected, "{input}");
        }
    }

    #[test]
    fn a_title_can_refer_to_the_number_of_an_earlier_block() {
        let example = ".First\n====\na\n====\n\n";

        for block in [
            "b",
            "NOTE: b",
            "____\nb\n____",
            "* b",
            "'''",
            "toc::[]",
            "|===\n|b\n|===",
            "[discrete]\n== b",
            // This title moves on to the paragraph below the section.
            "== b\n\nc",
        ] {
            let titles = captioned_titles(&format!("{example}.T {{example-number}}\n{block}"));

            assert_eq!(titles.len(), 2, "{block}: {titles:?}");
            assert!(
                titles.last().is_some_and(|title| title.ends_with("T 1")),
                "{block}: {titles:?}"
            );
        }
    }

    #[test]
    fn a_title_does_not_see_attributes_set_inside_its_block() {
        for (input, expected) in [
            (
                ":x: old\n\n.T {example-number} {x}\n====\n:x: new\n\na\n====",
                "Example 1. T 1 old",
            ),
            // The number of a figure inside the block.
            (
                ".T {example-number} {figure-number}\n====\n.F\nimage::a.png[]\n====",
                "Example 1. T 1 {figure-number}",
            ),
            // Only the nested block has a number.
            (
                "[caption=\"Foo \"]\n.T {example-number}\n=====\n.In\n====\na\n====\n=====",
                "Foo T {example-number}",
            ),
            (
                ":example-number: a\n\n.T {example-number}\n====\na\n====",
                "Example b. T b",
            ),
        ] {
            let titles = captioned_titles(input);
            assert_eq!(
                titles.first().map(String::as_str),
                Some(expected),
                "{input}"
            );
        }
    }

    #[test]
    fn a_title_of_a_block_with_an_id_sees_attributes_set_inside_it() {
        for (input, expected) in [
            // The block has a number, or none.
            ("[#e]\n.T {x}\n====\n:x: new\n\na\n====", "Example 1. T new"),
            ("[[e]]\n.T {x}\n****\n:x: new\n\na\n****", "T new"),
            (
                "[#e]\n.T {example-number} {x}\n====\n:x: new\n\na\n====",
                "Example 1. T 1 new",
            ),
            // The number of a figure inside the block.
            (
                "[#e]\n.T {figure-number}\n****\n.F\nimage::a.png[]\n****",
                "T 1",
            ),
            // The entry ends a counter of the same name.
            (
                "{counter:x}\n\n[#e]\n.T {x}\n====\n:x: new\n\na\n====",
                "Example 1. T new",
            ),
            // A counter in the title counts before one inside the block.
            (
                "[#e]\n.T {counter:n}\n====\na {counter:n}\n====",
                "Example 1. T 1",
            ),
            // A list, also inside a list item.
            ("[#e]\n.T {x}\n* a\n+\n:x: new\n+\nb", "T new"),
            ("a::\n[#e]\n.T {x}\n* b\n+\n:x: new\n+\nc", "T new"),
            ("* a\n\n[#e]\n.T {x}\n** b\n+\n:x: new\n+\nc", "T new"),
            // The title was carried here past a section heading.
            (
                ".T {x}\n== S\n\n[#e]\n====\n:x: new\n\na\n====",
                "Example 1. T new",
            ),
            // A `title` attribute is resolved along with the attribute list.
            ("[#e,title=\"T {x}\"]\n****\n:x: new\n\na\n****", "T old"),
        ] {
            let titles = captioned_titles(&format!(":x: old\n\n{input}"));
            assert_eq!(
                titles.first().map(String::as_str),
                Some(expected),
                "{input}"
            );
        }

        // A reference to the block shows the same title.
        let doc =
            Parser::default().parse(":x: old\n\n[#e]\n.T {x}\n****\n:x: new\n\na\n****\n\n<<e>>");

        assert_eq!(
            rendered_paragraphs(&doc).last().map(String::as_str),
            Some("<a href=\"#e\">T new</a>")
        );
    }

    #[test]
    fn a_title_above_a_section_heading_belongs_to_the_block_below() {
        for (input, expected) in [
            // The block's own number.
            (
                ".T {example-number}\n== S\n\n====\na\n====",
                &["Example 1. T 1"][..],
            ),
            (
                ".T {example-number}\n== S\n=== S2\n\n====\na\n====",
                &["Example 1. T 1"],
            ),
            // An attribute entry in between.
            (":x: old\n\n.T {x}\n== S\n:x: new\n\na", &["T new"]),
            // The heading counts first, and it counts once.
            (".T {counter:n}\n== S {counter:n}\n\na", &["T 2"]),
            // A title of the block's own replaces it.
            (".T {counter:n}\n== S\n\n.U {counter:n}\na", &["U 1"]),
            // As a `title` attribute.
            ("[title=\"T `a`\"]\n== S\n\nb", &["T <code>a</code>"]),
            ("[title='T `a`']\n== S\n\nb", &["T <code>a</code>"]),
        ] {
            assert_eq!(captioned_titles(input), expected, "{input}");
        }
    }

    #[test]
    fn a_title_above_a_section_heading_registers_nothing_until_claimed() {
        let footnotes = |input: &str| -> Vec<(String, String)> {
            Parser::default()
                .parse(input)
                .catalog()
                .footnotes()
                .iter()
                .map(|footnote| (footnote.index.clone(), footnote.text.clone()))
                .collect()
        };

        // No block claims the title.
        assert_eq!(footnotes(".T footnote:[t]\n== S"), []);

        assert_eq!(
            footnotes(".T footnote:[t]\n== S\n\na footnote:[a]"),
            [
                ("1".to_owned(), "t".to_owned()),
                ("2".to_owned(), "a".to_owned())
            ]
        );
    }

    #[test]
    fn a_warning_in_a_title_above_a_section_heading_has_its_location() {
        let doc = Parser::default().parse(":attribute-missing: warn\n\n.T {nope}\n== S\n\na");

        let warnings: Vec<_> = doc
            .warnings()
            .map(|warning| (warning.location.line(), warning.location.data()))
            .collect();

        assert_eq!(warnings, [(3, "{nope}")]);
    }

    #[test]
    fn a_title_substituted_again_keeps_its_footnotes() {
        for (input, texts) in [
            (
                ".T {example-number} footnote:n[a]\n====\nb footnote:n[] footnote:[c]\n====",
                ["a", "c"],
            ),
            (
                ":x: old\n\n[#e]\n.T footnote:n[{x}]\n====\n:x: new\n\nb footnote:n[] footnote:[c]\n====",
                ["new", "c"],
            ),
        ] {
            let doc = Parser::default().parse(input);

            let footnotes: Vec<_> = doc
                .catalog()
                .footnotes()
                .iter()
                .map(|footnote| footnote.text.as_str())
                .collect();

            assert_eq!(footnotes, texts, "{input}");

            // The title defines the footnote, and the paragraph refers to it.
            let block = doc.child_blocks().last().unwrap();
            let title = block.title().unwrap();
            assert!(title.contains("id=\"_footnote_n\""), "{title}");

            let paragraphs = rendered_paragraphs(&doc);
            assert!(
                paragraphs
                    .last()
                    .is_some_and(|text| text.contains("footnoteref")),
                "{paragraphs:?}"
            );
        }
    }

    #[test]
    fn a_title_substituted_again_can_have_other_footnotes() {
        // (index, text) of each footnote.
        for (input, expected) in [
            // The title gets a footnote that it didn't have the first time.
            (
                ":x: a\n\n[#e]\n.T {x}\n====\n:x: footnote:[t]\n\nb footnote:[b]\n====\n\nc footnote:[c]",
                &[("1", "b"), ("2", "t"), ("3", "c")][..],
            ),
            // Its footnote has another ID.
            (
                ":x: i\n\n[#e]\n.T footnote:{x}[t]\n====\n:x: j\n\nb footnote:[b] footnote:i[]\n====",
                &[("1", "t"), ("2", "b"), ("3", "t")],
            ),
            // It loses its footnote.
            (
                ":x: footnote:[t]\n\n[#e]\n.T {x}\n====\n:x: a\n\nb footnote:[b]\n====",
                &[("1", "t"), ("2", "b")],
            ),
        ] {
            let doc = Parser::default().parse(input);

            let footnotes: Vec<_> = doc
                .catalog()
                .footnotes()
                .iter()
                .map(|footnote| (footnote.index.as_str(), footnote.text.as_str()))
                .collect();

            assert_eq!(footnotes, expected, "{input}");
        }
    }

    #[test]
    fn a_title_substituted_again_replaces_its_images_and_links() {
        let doc = Parser::default().with_catalog_assets(true).parse(
            ":x: old\n\n[#e]\n.T image:{x}.png[] link:{x}.html[l]\n****\n:x: new\n\nimage:in.png[] link:in.html[l]\n****",
        );

        let images: Vec<_> = doc
            .catalog()
            .images()
            .iter()
            .map(|image| image.target.as_str())
            .collect();

        assert_eq!(images, ["new.png", "in.png"]);
        assert_eq!(doc.catalog().links(), ["new.html", "in.html"]);
    }

    #[test]
    fn a_title_with_a_number_counts_only_once() {
        let doc = Parser::default().parse(
            ".T {example-number} {counter:n} footnote:[a]\n====\nb {counter:n} footnote:[c]\n====\n\nd {n}",
        );

        let block = doc.child_blocks().next().unwrap();
        let title = block.title().unwrap();
        assert!(title.starts_with("T 1 1 "), "{title}");
        assert!(title.contains(">1</a>"), "{title}");

        let paragraphs = rendered_paragraphs(&doc);
        assert_eq!(paragraphs.last().map(String::as_str), Some("d 2"));

        let footnotes: Vec<_> = doc
            .catalog()
            .footnotes()
            .iter()
            .map(|footnote| (footnote.index.as_str(), footnote.text.as_str()))
            .collect();

        assert_eq!(footnotes, [("1", "a"), ("2", "c")]);
    }

    #[test]
    fn a_title_with_a_number_warns_only_once() {
        let missing = |input: &str| -> Vec<String> {
            Parser::default()
                .parse(&format!(":attribute-missing: warn\n\n{input}"))
                .warnings()
                .map(|warning| format!("{:?}", warning.kind))
                .collect()
        };

        // The first substitution finds no number, which is no problem.
        assert_eq!(
            missing(".T {example-number}\n====\na\n===="),
            Vec::<String>::new()
        );

        let warnings = missing(".T {example-number} {nope}\n====\na {nada}\n====");
        assert_eq!(warnings.len(), 2, "{warnings:?}");
        assert!(warnings.iter().any(|warning| warning.contains("nope")));
        assert!(warnings.iter().any(|warning| warning.contains("nada")));
    }

    #[test]
    fn a_reference_shows_a_title_with_the_number_of_its_own_block() {
        assert_eq!(
            rendered_paragraphs(
                &Parser::default().parse("[#e]\n.T {example-number}\n====\n====\n\nSee <<e>>.")
            ),
            [r##"See <a href="#e">T 1</a>."##]
        );
    }

    #[test]
    fn a_number_that_is_not_assigned_stays_a_reference() {
        assert_eq!(
            captioned_titles(".T {example-number}\n[caption=]\n====\na\n===="),
            ["T {example-number}"]
        );
    }
}
