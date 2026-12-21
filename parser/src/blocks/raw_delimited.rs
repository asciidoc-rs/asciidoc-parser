use crate::{
    HasSpan, Parser, Span,
    attributes::Attrlist,
    blocks::{
        ChildBlocks, CommonMetadata, ContentModel, IsBlock, IsBlockSealed,
        adjust_verbatim_indentation, caption::assign_block_caption, fenced_code_attrlist,
        fenced_code_linenums, metadata::BlockMetadata, parse_utils::normalize_line_endings,
        promoted_listing_attrlist, source_block_attrlist,
    },
    content::{Content, SubstitutionGroup, inline_builder::CatalogedAnchors},
    inlines::InlineNode,
    span::MatchedItem,
    strings::CowStr,
    warnings::{MatchAndWarnings, Warning, WarningKind},
};

/// A delimited block that contains verbatim, raw, or comment text. The content
/// between the matching delimiters is not parsed for block syntax.
///
/// The following delimiters are recognized as raw delimited blocks:
///
/// | Delimiter | Content type |
/// |-----------|--------------|
/// | `////`    | Comment      |
/// | `----`    | Listing      |
/// | `` ``` `` | Listing (fenced) |
/// | `....`    | Literal      |
/// | `++++`    | Passthrough  |
///
/// The fenced code block delimiter (three backticks) is a shorthand for a
/// listing block. Like the open-block delimiter, it has a fixed length; four
/// or more backticks are not a fence.
///
/// A fenced code block is a shorthand for a source block, so its attribute
/// list always carries the `source` block style (synthesized when the author
/// gave none). A language may be declared on the opening fence
/// (`` ```ruby ``) — equivalent to `[source,ruby]` over a listing block —
/// and the closing fence is then a bare `` ``` ``. This parser records the
/// language for a downstream renderer but performs no syntax highlighting
/// itself.
///
/// The `source-language` document attribute supplies the language of a
/// fenced code block or `[source]` block that has none of its own, and it
/// promotes a `----` listing block with no explicit style to a source block
/// (as a second positional attribute, `[,ruby]`, also does): its style
/// becomes `source`. A source block's language is read from its named
/// `language` attribute or, failing that, its second positional attribute;
/// a language this parser resolves for the block is recorded in one of the
/// two. An explicit
/// `[listing]` style is never promoted. A source block reached any of these
/// ways honors the `source-indent` document attribute.
///
/// In addition, an open-block delimiter (`--`) is recognized here when it
/// carries a verbatim masquerade style: `source` or `listing` (parsed as a
/// listing block) or `literal` (parsed as a literal block). Every other open
/// block is handled by
/// [`CompoundDelimitedBlock`](crate::blocks::CompoundDelimitedBlock).
#[derive(Clone, Eq, Hash, PartialEq)]
pub struct RawDelimitedBlock<'src> {
    content: Content<'src>,
    content_model: ContentModel,
    context: CowStr<'src>,
    source: Span<'src>,
    meta: CommonMetadata<'src>,
    substitution_group: SubstitutionGroup,
}

impl std::fmt::Debug for RawDelimitedBlock<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RawDelimitedBlock")
            .field("content", &self.content)
            .field("content_model", &self.content_model)
            .field("context", &self.context)
            .field("source", &self.source)
            .field("title_source", &self.meta.title_source())
            .field("title", &self.meta.title())
            .field("caption", &self.meta.caption())
            .field("number", &self.meta.number())
            .field("anchor", &self.meta.anchor())
            .field("anchor_reftext", &self.meta.anchor_reftext())
            .field("attrlist", &self.meta.attrlist())
            .field("substitution_group", &self.substitution_group)
            .finish()
    }
}

impl<'src> RawDelimitedBlock<'src> {
    /// Returns a document-order iterator over this block's direct child blocks.
    ///
    /// A raw delimited block (listing, literal, or passthrough) holds verbatim
    /// or raw content rather than child blocks, so this iterator is always
    /// empty. See [`FindBlocks`](crate::blocks::FindBlocks) to search from a
    /// [`Block`](crate::blocks::Block) or [`Document`](crate::Document).
    pub fn child_blocks(&self) -> ChildBlocks<'_, 'src> {
        ChildBlocks::empty()
    }

    /// Returns the block's title as a mutable [`Content`], if the block has
    /// one.
    ///
    /// This narrow seam exists for the document-order title resolution pass
    /// (see `document::title_refs`), which installs the re-rendered title
    /// after resolving any cross-references embedded in it. All other access
    /// goes through the read-only [`IsBlock::title`]/[`IsBlock::title_content`]
    /// accessors.
    pub(crate) fn title_content_mut(&mut self) -> Option<&mut Content<'src>> {
        self.meta.title_mut()
    }

    pub(crate) fn is_valid_delimiter(line: &Span<'src>) -> bool {
        let data = line.data();

        // The fenced code block delimiter is exactly three backticks,
        // optionally followed by a language on the opening fence
        // (```ruby). Unlike the four-character verbatim/raw delimiters,
        // its backtick run has a fixed length (as with the
        // two-character open-block delimiter): a run of four
        // or more backticks is not a fence.
        if data == "```" || fenced_code_info(line).is_some() {
            return true;
        }

        // Every character after the initial four must match the fourth
        // (delimiter) character. This matches Asciidoctor, whose
        // `is_delimited_block?` requires the run following the leading char to
        // be uniform (see https://github.com/asciidoc-rs/asciidoc-parser/issues/145
        // and https://gitlab.eclipse.org/eclipse/asciidoc-lang/asciidoc-lang/-/issues/56):
        // `----xyz` is not a delimiter, but `----` plus any number of `-` is.

        if data.len() >= 4 {
            if data.starts_with("////") {
                data.split_at(4).1.chars().all(|c| c == '/')
            } else if data.starts_with("----") {
                data.split_at(4).1.chars().all(|c| c == '-')
            } else if data.starts_with("....") {
                data.split_at(4).1.chars().all(|c| c == '.')
            } else if data.starts_with("++++") {
                data.split_at(4).1.chars().all(|c| c == '+')
            } else {
                false
            }
        } else {
            false
        }
    }

    pub(crate) fn parse(
        metadata: &BlockMetadata<'src>,
        parser: &mut Parser,
    ) -> Option<MatchAndWarnings<'src, Option<MatchedItem<'src, Self>>>> {
        let delimiter = metadata.block_start.take_normalized_line();
        let delimiter_data = delimiter.item.data();

        // The line that closes the block. Every delimiter closes on a line that
        // matches it exactly, except a language-aware fenced code block
        // (```ruby), whose closing fence is a bare ``` — set below.
        let mut close_delimiter = delimiter_data;

        // The info string on the opening fence of a language-aware fenced code
        // block (```ruby): its language and whether it requests line numbers.
        let mut fence_info: Option<FenceInfo<'src>> = None;

        // A `--` open-block delimiter normally forms a compound (open) block,
        // but a verbatim masquerade style (`source`, `listing`, or
        // `literal`) set on it turns the block into a verbatim raw
        // block. Every other delimiter must be at least four characters
        // long.
        let (content_model, context, substitution_group) = if delimiter_data == "--" {
            // A plain or compound-styled open block returns `None` here and is
            // handled by `CompoundDelimitedBlock` instead.
            open_block_verbatim_masquerade(metadata.attrlist.as_ref())?
        } else if delimiter_data == "```" {
            // A fenced code block (three backticks) is a verbatim listing
            // block. Its delimiter has a fixed length, so no
            // trailing-character validity check is required. The
            // closing fence must match the opening delimiter
            // exactly, which the scan loop below enforces.
            (
                ContentModel::Verbatim,
                "listing",
                SubstitutionGroup::Verbatim,
            )
        } else if let Some(info) = fenced_code_info(&delimiter.item) {
            // A fenced code block whose opening fence carries an info string
            // (```ruby) is shorthand for a source block: `[source,<language>]`
            // over a listing block. The closing fence is a bare ``` (the info
            // string appears only on the opening fence). The language, and the
            // `linenums` request text after a comma makes (```ruby,numbered),
            // are recorded on the block's attribute list below so a downstream
            // renderer can resolve them.
            close_delimiter = "```";
            fence_info = Some(info);
            (
                ContentModel::Verbatim,
                "listing",
                SubstitutionGroup::Verbatim,
            )
        } else {
            if delimiter.item.len() < 4 {
                return None;
            }

            let block_type = match delimiter_data
                .split_at_checked(delimiter_data.len().min(4))?
                .0
            {
                "////" => (ContentModel::Raw, "comment", SubstitutionGroup::None),
                "----" => (
                    ContentModel::Verbatim,
                    "listing",
                    SubstitutionGroup::Verbatim,
                ),
                "...." => (
                    ContentModel::Verbatim,
                    "literal",
                    SubstitutionGroup::Verbatim,
                ),
                "++++" => pass_or_stem_block_type(metadata.attrlist.as_ref()),
                _ => {
                    return None;
                }
            };

            // The four-character delimiters require a validity check (the
            // trailing characters must match the first four); the `--` open
            // delimiter is matched exactly above.
            if !Self::is_valid_delimiter(&delimiter.item) {
                return None;
            }

            block_type
        };

        // The block's effective attribute list, and whether it is a source
        // block. As in Asciidoctor's `Parser.next_block`:
        //
        // * a fenced code block is always a source block, whose language is the
        //   one on its opening fence or else the `source-language` document
        //   attribute;
        // * every source block records its resolved `language` and `linenums`
        //   as named attributes (see `blocks::source_language`);
        // * a `source`-styled listing block with no language of its own takes
        //   the `source-language` document attribute; and
        // * a listing block with *no* explicit style is promoted to a source
        //   block when it has a language: its second positional attribute
        //   (`[,ruby]`) or else the `source-language` document attribute. An
        //   explicit style (`[listing]`) is never promoted.
        //
        // Every other block keeps the author's own attribute list.
        let empty_source = delimiter.item.discard_all();
        let style = metadata.attrlist.as_ref().and_then(|a| a.block_style());
        let (attrlist, is_source) = if context == "listing" && delimiter_data.starts_with("```") {
            let attrlist = fenced_code_attrlist(
                metadata.attrlist.as_ref(),
                fence_info.and_then(|info| info.language),
                fence_info.is_some_and(|info| info.linenums),
                empty_source,
                parser,
            );
            (Some(fenced_code_linenums(attrlist, parser)), true)
        } else if style == Some("source") && (context == "listing" || context == "literal") {
            // A `source` style makes a source block of a listing block, of an
            // open block (parsed as a listing block above), and of a literal
            // block (`....`, which resolves to the `listing` context).
            (
                metadata
                    .attrlist
                    .clone()
                    .map(|a| source_block_attrlist(a, parser)),
                true,
            )
        } else if context == "listing" && style.is_none() {
            match promoted_listing_attrlist(metadata.attrlist.as_ref(), empty_source, parser) {
                Some(attrlist) => (Some(attrlist), true),
                None => (metadata.attrlist.clone(), false),
            }
        } else {
            (metadata.attrlist.clone(), false)
        };

        // Assign the caption (and its number) from the block's context. Among
        // the raw delimited contexts only `listing` is captionable (a `source`
        // block resolves to the `listing` context); for every other context
        // `assign_block_caption` returns `None`. The caption is computed once,
        // here, so the context counter is consumed exactly once regardless of
        // which return path the block takes below.
        let caption =
            assign_block_caption(parser, context, attrlist.as_ref(), metadata.title.is_some());
        let number = caption.as_ref().and_then(|c| c.number);
        let caption = caption.map(|c| c.prefix);

        // A source block (resolved above) falls back to the `source-indent`
        // document attribute when it has no `indent` attribute of its own.

        // Build the block's finished content from the source lines between its
        // delimiters (`lines`, which still ends with the last content line's
        // line ending), and resolve its effective substitution group. Both
        // return paths below — a closed block and an unterminated one, which
        // (as in Asciidoctor) runs to the end of the document — go through
        // this one function, so they process their content identically.
        let mut warnings: Vec<Warning<'src>> = vec![];
        let mut finish_content = |lines: Span<'src>| -> (Content<'src>, SubstitutionGroup) {
            // Line endings are normalized to LF first, as Asciidoctor's reader
            // does for every line it reads, so the rendered content of a block
            // read from a CRLF source carries no carriage returns. They are
            // normalized before the last line ending is dropped, so each line
            // loses exactly one.
            let span = lines.trim_trailing_line_end();
            let text = normalize_line_endings(lines.data());

            // Apply the verbatim `indent`/`tabsize` adjustments, recording a
            // warning for any width that had to be clamped.
            let mut content = match content_model {
                ContentModel::Verbatim => {
                    match adjust_verbatim_indentation(&text, attrlist.as_ref(), is_source, parser) {
                        Some((adjusted, clamped)) => {
                            warnings.extend(
                                clamped
                                    .into_iter()
                                    .map(|warning| Warning::new(delimiter.item, warning)),
                            );
                            Content::from_filtered(span, adjusted)
                        }
                        None => Content::from_filtered(span, text),
                    }
                }
                _ => Content::from_filtered(span, text),
            };

            // A comment block (`////` or a `[comment]` open block) is never
            // interpreted, so a `subs` attribute must not override its (empty)
            // substitution group; every other raw context honors a `subs`
            // override.
            let substitution_group = if context == "comment" {
                substitution_group.clone()
            } else {
                substitution_group
                    .override_via_attrlist(attrlist.as_ref(), Some(parser))
                    .without_unused_callouts(&content.rendered)
            };

            // None of the content's inline anchors is cataloged, even under
            // `subs=+macros`: Asciidoctor catalogs a paragraph's anchors as it
            // reads one, and reads a delimited block's lines without looking
            // for any, so an anchor here is only converted.
            substitution_group.apply_cataloging(
                &mut content,
                parser,
                attrlist.as_ref(),
                CatalogedAnchors::Nothing,
            );

            // As in Asciidoctor's `Block#content`, a verbatim or raw block's
            // content loses its leading and trailing blank lines once the
            // substitutions have run, so a line that only becomes empty
            // through them (`{empty}`) goes too. A comment block is never
            // rendered, so its retained text is left as written.
            if context != "comment" {
                content.strip_blank_edge_lines(parser);
            }

            (content, substitution_group)
        };

        let content_start = delimiter.after;
        let mut next = content_start;

        while !next.is_empty() {
            let line = next.take_normalized_line();
            if line.item.data() == close_delimiter {
                let (content, substitution_group) =
                    finish_content(content_start.trim_remainder(next));

                return Some(MatchAndWarnings {
                    item: Some(MatchedItem {
                        item: Self {
                            content,
                            content_model,
                            context: context.into(),
                            source: metadata
                                .source
                                .trim_remainder(line.after)
                                .trim_trailing_line_end(),
                            meta: CommonMetadata::new(
                                metadata.title_source,
                                metadata.title.clone(),
                                metadata.anchor,
                                metadata.anchor_reftext,
                                attrlist.clone(),
                            )
                            .with_caption(caption.clone(), number),
                            substitution_group,
                        },
                        after: line.after,
                    }),
                    warnings,
                });
            }

            next = line.after;
        }

        let (content, substitution_group) = finish_content(content_start.trim_remainder(next));

        warnings.insert(
            0,
            Warning::new(delimiter.item, WarningKind::UnterminatedDelimitedBlock),
        );

        Some(MatchAndWarnings {
            item: Some(MatchedItem {
                item: Self {
                    content,
                    content_model,
                    context: context.into(),
                    source: metadata
                        .source
                        .trim_remainder(next)
                        .trim_trailing_line_end(),
                    meta: CommonMetadata::new(
                        metadata.title_source,
                        metadata.title.clone(),
                        metadata.anchor,
                        metadata.anchor_reftext,
                        attrlist,
                    )
                    .with_caption(caption, number),
                    substitution_group,
                },
                after: next,
            }),
            warnings,
        })
    }

    /// Return the interpreted content of this block.
    pub fn content(&self) -> &Content<'src> {
        &self.content
    }
}

/// The info string on the opening fence of a fenced code block (the text
/// after `` ``` ``), resolved as Asciidoctor's `Parser.next_block` resolves it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct FenceInfo<'src> {
    /// The language declared on the fence, or `None` when the info string
    /// resolves to an empty language (`` ``` ,numbered ``), in which case the
    /// `source-language` document attribute applies.
    language: Option<Span<'src>>,

    /// Whether the info string requests line numbering (text after a comma,
    /// as in `` ```ruby,numbered ``).
    linenums: bool,
}

/// The characters Ruby's `String#strip` removes.
const RUBY_WHITESPACE: [char; 7] = [' ', '\t', '\n', '\r', '\x0C', '\x0B', '\0'];

/// If `line` opens a language-aware fenced code block, return its resolved
/// info string.
///
/// A language-aware fence is exactly three backticks immediately followed by a
/// non-blank info string (`` ```ruby ``). A bare `` ``` `` fence, a run of four
/// or more backticks, and any non-fence line all return `None`.
///
/// The info string is split as Asciidoctor 2.0.26 splits it (the
/// `:fenced_code` arm of `Parser.next_block`), after trailing whitespace is
/// removed as Asciidoctor's reader removes it from every line:
///
/// * If it contains a comma at a position other than the first, the language is
///   the text before the first comma, stripped, and any text after that comma
///   requests line numbering.
/// * If it starts with a comma, the whole info string is the language (`,` or
///   `, numbered`), and it requests line numbering when more text follows the
///   comma.
/// * Otherwise, the language is the whole info string with its leading
///   whitespace removed (`ruby x`).
fn fenced_code_info<'src>(line: &Span<'src>) -> Option<FenceInfo<'src>> {
    let rest = line.data().strip_prefix("```")?;

    // A fourth backtick makes this a longer run, which is not a fence.
    if rest.starts_with('`') {
        return None;
    }

    let info = line.discard(3);
    let info = info.slice_to(..info.data().trim_end_matches(RUBY_WHITESPACE).len());

    // A bare fence (or one followed only by whitespace) carries no info
    // string.
    if info.is_empty() {
        return None;
    }

    let data = info.data();
    let (language, linenums) = match data.split_once(',') {
        Some(("", after)) => (info, !after.is_empty()),
        Some((before, after)) => {
            let start = before.len() - before.trim_start_matches(RUBY_WHITESPACE).len();
            let end = before.trim_end_matches(RUBY_WHITESPACE).len().max(start);
            (info.slice(start..end), !after.is_empty())
        }
        None => {
            let start = data.len() - data.trim_start_matches(RUBY_WHITESPACE).len();
            (info.slice_from(start..), false)
        }
    };

    Some(FenceInfo {
        language: (!language.is_empty()).then_some(language),
        linenums,
    })
}

/// Resolve a raw or verbatim masquerade style set on an open block (`--`).
///
/// A block style replaces the open-block context only on an open block (every
/// other delimited block keeps its own context). This parser claims an open
/// block whose style turns it into a raw delimited block:
///
/// * the verbatim contexts — `source` and `listing` (both rendered as a listing
///   block), or `literal` — make the open block a verbatim raw block;
/// * the `pass` context makes the open block a passthrough (raw) block, whose
///   content is emitted with no substitutions and no block parsing; and
/// * the `comment` context makes the open block a comment block — the alternate
///   open-block form of a `////` comment block. Its content is retained in the
///   parsed model (this parser deliberately does not discard comments) but is
///   raw: no substitutions are applied and no AsciiDoc syntax within it,
///   including preprocessor directives, is interpreted.
///
/// Returns the resulting content model, context, and substitution group, or
/// `None` when the style is absent or names a context that keeps the compound
/// (open) content model (e.g. `sidebar`, `example`, `quote`), which is handled
/// elsewhere.
fn open_block_verbatim_masquerade(
    attrlist: Option<&Attrlist<'_>>,
) -> Option<(ContentModel, &'static str, SubstitutionGroup)> {
    match attrlist?.block_style()? {
        "source" | "listing" => Some((
            ContentModel::Verbatim,
            "listing",
            SubstitutionGroup::Verbatim,
        )),
        "literal" => Some((
            ContentModel::Verbatim,
            "literal",
            SubstitutionGroup::Verbatim,
        )),
        "pass" => Some((ContentModel::Raw, "pass", SubstitutionGroup::Pass)),
        "comment" => Some((ContentModel::Raw, "comment", SubstitutionGroup::None)),
        _ => None,
    }
}

/// Resolve the content model, context, and substitution group for a passthrough
/// (`++++`) delimited block.
///
/// A passthrough block normally has the `pass` context and applies no
/// substitutions. When it carries a STEM style (`stem`, `asciimath`, or
/// `latexmath`), it instead becomes a `stem` block: a raw block whose
/// expression has only the special characters substitution applied (the
/// notation's math delimiters are added by the converter at render time).
fn pass_or_stem_block_type(
    attrlist: Option<&Attrlist<'_>>,
) -> (ContentModel, &'static str, SubstitutionGroup) {
    match attrlist.and_then(|a| a.block_style()) {
        Some("stem") | Some("asciimath") | Some("latexmath") => {
            (ContentModel::Raw, "stem", SubstitutionGroup::Stem)
        }
        _ => (ContentModel::Raw, "pass", SubstitutionGroup::Pass),
    }
}

impl<'src> IsBlockSealed<'src> for RawDelimitedBlock<'src> {}

impl<'src> RawDelimitedBlock<'src> {
    pub(crate) fn content_mut(&mut self) -> Option<&mut Content<'src>> {
        Some(&mut self.content)
    }
}

impl<'src> IsBlock<'src> for RawDelimitedBlock<'src> {
    fn content_model(&self) -> ContentModel {
        self.content_model
    }

    fn rendered_content(&self) -> Option<&str> {
        Some(self.content.rendered())
    }

    fn inlines(&self) -> Option<&[InlineNode<'src>]> {
        Some(self.content.inlines())
    }

    fn raw_context(&self) -> CowStr<'src> {
        self.context.clone()
    }

    fn title_source(&self) -> Option<Span<'src>> {
        self.meta.title_source()
    }

    fn title(&self) -> Option<&str> {
        self.meta.title().map(Content::rendered_str)
    }

    fn title_content(&self) -> Option<&Content<'src>> {
        self.meta.title()
    }

    fn caption(&self) -> Option<&str> {
        self.meta.caption()
    }

    fn number(&self) -> Option<usize> {
        self.meta.number()
    }

    fn anchor(&self) -> Option<Span<'src>> {
        self.meta.anchor()
    }

    fn anchor_reftext(&self) -> Option<Span<'src>> {
        self.meta.anchor_reftext()
    }

    fn attrlist(&self) -> Option<&Attrlist<'src>> {
        self.meta.attrlist()
    }

    fn substitution_group(&self) -> SubstitutionGroup {
        self.substitution_group.clone()
    }
}

impl<'src> HasSpan<'src> for RawDelimitedBlock<'src> {
    fn span(&self) -> Span<'src> {
        self.source
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    mod is_valid_delimiter {
        use crate::blocks::RawDelimitedBlock;

        #[test]
        fn comment() {
            assert!(RawDelimitedBlock::is_valid_delimiter(&crate::Span::new(
                "////"
            )));
            assert!(RawDelimitedBlock::is_valid_delimiter(&crate::Span::new(
                "/////"
            )));
            assert!(RawDelimitedBlock::is_valid_delimiter(&crate::Span::new(
                "/////////"
            )));

            assert!(!RawDelimitedBlock::is_valid_delimiter(&crate::Span::new(
                "///"
            )));
            assert!(!RawDelimitedBlock::is_valid_delimiter(&crate::Span::new(
                "//-/"
            )));
            assert!(!RawDelimitedBlock::is_valid_delimiter(&crate::Span::new(
                "////-"
            )));
            assert!(!RawDelimitedBlock::is_valid_delimiter(&crate::Span::new(
                "//////////x"
            )));
        }

        #[test]
        fn example() {
            assert!(!RawDelimitedBlock::is_valid_delimiter(&crate::Span::new(
                "===="
            )));
            assert!(!RawDelimitedBlock::is_valid_delimiter(&crate::Span::new(
                "====="
            )));
            assert!(!RawDelimitedBlock::is_valid_delimiter(&crate::Span::new(
                "==="
            )));
        }

        #[test]
        fn listing() {
            assert!(RawDelimitedBlock::is_valid_delimiter(&crate::Span::new(
                "----"
            )));
            assert!(RawDelimitedBlock::is_valid_delimiter(&crate::Span::new(
                "-----"
            )));
            assert!(RawDelimitedBlock::is_valid_delimiter(&crate::Span::new(
                "---------"
            )));

            assert!(!RawDelimitedBlock::is_valid_delimiter(&crate::Span::new(
                "---"
            )));
            assert!(!RawDelimitedBlock::is_valid_delimiter(&crate::Span::new(
                "--/-"
            )));
            assert!(!RawDelimitedBlock::is_valid_delimiter(&crate::Span::new(
                "----/"
            )));
            assert!(!RawDelimitedBlock::is_valid_delimiter(&crate::Span::new(
                "----------x"
            )));
        }

        #[test]
        fn fenced() {
            // The fenced code block delimiter is exactly three backticks ...
            assert!(RawDelimitedBlock::is_valid_delimiter(&crate::Span::new(
                "```"
            )));

            // ... optionally followed by a language on the opening fence.
            assert!(RawDelimitedBlock::is_valid_delimiter(&crate::Span::new(
                "```java"
            )));
            assert!(RawDelimitedBlock::is_valid_delimiter(&crate::Span::new(
                "```ruby"
            )));

            // A run of four or more backticks is not a fence (the backtick run
            // has a fixed length, unlike the four-character delimiters).
            assert!(!RawDelimitedBlock::is_valid_delimiter(&crate::Span::new(
                "````"
            )));
            assert!(!RawDelimitedBlock::is_valid_delimiter(&crate::Span::new(
                "``"
            )));

            // Backticks followed only by whitespace declare no language, so the
            // line is not a language-aware fence.
            assert!(!RawDelimitedBlock::is_valid_delimiter(&crate::Span::new(
                "```\t"
            )));
            assert!(super::super::fenced_code_info(&crate::Span::new("```  ")).is_none());

            // Without a comma, the language is the whole info string with its
            // leading whitespace removed; interior text is kept.
            assert_eq!(fence("``` ruby extra"), Some((Some("ruby extra"), false)));
        }

        /// Return the language and `linenums` request resolved from the
        /// opening fence `line`, or `None` when it is not a language-aware
        /// fence.
        fn fence(line: &'static str) -> Option<(Option<&'static str>, bool)> {
            super::super::fenced_code_info(&crate::Span::new(line))
                .map(|info| (info.language.map(|l| l.data()), info.linenums))
        }

        #[test]
        fn fenced_code_info_string() {
            // Text after a comma requests line numbers; the language is the
            // text before the comma.
            assert_eq!(fence("```ruby,numbered"), Some((Some("ruby"), true)));

            // The language before the comma is stripped on both sides.
            assert_eq!(
                fence("``` javascript, numbered"),
                Some((Some("javascript"), true))
            );

            // A trailing comma with nothing after it requests no line numbers.
            assert_eq!(fence("```ruby,"), Some((Some("ruby"), false)));

            // Trailing whitespace is removed first (as Asciidoctor's reader
            // does), so a comma followed only by whitespace is still trailing.
            assert_eq!(fence("```ruby, \t"), Some((Some("ruby"), false)));

            // Without a comma, interior text is part of the language.
            assert_eq!(fence("```ruby x"), Some((Some("ruby x"), false)));

            // A leading comma keeps the whole info string as the language and
            // requests line numbers only when more text follows the comma.
            assert_eq!(fence("```,"), Some((Some(","), false)));
            assert_eq!(fence("```, numbered"), Some((Some(", numbered"), true)));

            // Blank text before a later comma is an empty language (resolved
            // from `source-language` instead) that still requests line
            // numbers.
            assert_eq!(fence("``` ,numbered"), Some((None, true)));
            assert_eq!(fence("``` ,"), Some((None, false)));
        }

        #[test]
        fn literal() {
            assert!(RawDelimitedBlock::is_valid_delimiter(&crate::Span::new(
                "...."
            )));
            assert!(RawDelimitedBlock::is_valid_delimiter(&crate::Span::new(
                "....."
            )));
            assert!(RawDelimitedBlock::is_valid_delimiter(&crate::Span::new(
                "........."
            )));

            assert!(!RawDelimitedBlock::is_valid_delimiter(&crate::Span::new(
                "..."
            )));
            assert!(!RawDelimitedBlock::is_valid_delimiter(&crate::Span::new(
                "../."
            )));
            assert!(!RawDelimitedBlock::is_valid_delimiter(&crate::Span::new(
                "..../"
            )));
            assert!(!RawDelimitedBlock::is_valid_delimiter(&crate::Span::new(
                "..........x"
            )));
        }

        #[test]
        fn sidebar() {
            assert!(!RawDelimitedBlock::is_valid_delimiter(&crate::Span::new(
                "****"
            )));
            assert!(!RawDelimitedBlock::is_valid_delimiter(&crate::Span::new(
                "*****"
            )));
            assert!(!RawDelimitedBlock::is_valid_delimiter(&crate::Span::new(
                "***"
            )));
        }

        #[test]
        fn table() {
            assert!(!RawDelimitedBlock::is_valid_delimiter(&crate::Span::new(
                "|==="
            )));
            assert!(!RawDelimitedBlock::is_valid_delimiter(&crate::Span::new(
                ",==="
            )));
            assert!(!RawDelimitedBlock::is_valid_delimiter(&crate::Span::new(
                ":==="
            )));
            assert!(!RawDelimitedBlock::is_valid_delimiter(&crate::Span::new(
                "!==="
            )));
        }

        #[test]
        fn pass() {
            assert!(RawDelimitedBlock::is_valid_delimiter(&crate::Span::new(
                "++++"
            )));
            assert!(RawDelimitedBlock::is_valid_delimiter(&crate::Span::new(
                "+++++"
            )));
            assert!(RawDelimitedBlock::is_valid_delimiter(&crate::Span::new(
                "+++++++++"
            )));

            assert!(!RawDelimitedBlock::is_valid_delimiter(&crate::Span::new(
                "+++"
            )));
            assert!(!RawDelimitedBlock::is_valid_delimiter(&crate::Span::new(
                "++/+"
            )));
            assert!(!RawDelimitedBlock::is_valid_delimiter(&crate::Span::new(
                "++++/"
            )));
            assert!(!RawDelimitedBlock::is_valid_delimiter(&crate::Span::new(
                "++++++++++x"
            )));
        }

        #[test]
        fn quote() {
            assert!(!RawDelimitedBlock::is_valid_delimiter(&crate::Span::new(
                "____"
            )));
            assert!(!RawDelimitedBlock::is_valid_delimiter(&crate::Span::new(
                "_____"
            )));
            assert!(!RawDelimitedBlock::is_valid_delimiter(&crate::Span::new(
                "___"
            )));
        }
    }

    mod parse {
        use crate::{blocks::metadata::BlockMetadata, tests::prelude::*};

        #[test]
        fn err_invalid_delimiter() {
            let mut parser = Parser::default();
            assert!(
                crate::blocks::RawDelimitedBlock::parse(&BlockMetadata::new(""), &mut parser)
                    .is_none()
            );

            let mut parser = Parser::default();
            assert!(
                crate::blocks::RawDelimitedBlock::parse(&BlockMetadata::new("..."), &mut parser)
                    .is_none()
            );

            let mut parser = Parser::default();
            assert!(
                crate::blocks::RawDelimitedBlock::parse(&BlockMetadata::new("++++x"), &mut parser)
                    .is_none()
            );

            let mut parser = Parser::default();
            assert!(
                crate::blocks::RawDelimitedBlock::parse(&BlockMetadata::new("____x"), &mut parser)
                    .is_none()
            );

            let mut parser = Parser::default();
            assert!(
                crate::blocks::RawDelimitedBlock::parse(&BlockMetadata::new("====x"), &mut parser)
                    .is_none()
            );

            let mut parser = Parser::default();
            assert!(
                crate::blocks::RawDelimitedBlock::parse(&BlockMetadata::new("==\n=="), &mut parser)
                    .is_none()
            );

            let mut parser = Parser::default();
            assert!(
                crate::blocks::RawDelimitedBlock::parse(&BlockMetadata::new("===😀"), &mut parser)
                    .is_none()
            );
        }

        #[test]
        fn err_unterminated() {
            let mut parser = Parser::default();

            let maw = crate::blocks::RawDelimitedBlock::parse(
                &BlockMetadata::new("....\nblah blah blah"),
                &mut parser,
            )
            .unwrap();

            assert_eq!(
                maw.warnings,
                vec![Warning {
                    location: Span {
                        data: "....",
                        line: 1,
                        col: 1,
                        offset: 0,
                    },
                    kind: WarningKind::UnterminatedDelimitedBlock,
                }]
            );
        }
    }

    mod comment {
        use crate::{
            blocks::{ContentModel, IsBlock, metadata::BlockMetadata},
            tests::prelude::*,
        };

        #[test]
        fn empty() {
            let mut parser = Parser::default();
            let maw = crate::blocks::RawDelimitedBlock::parse(
                &BlockMetadata::new("////\n////"),
                &mut parser,
            )
            .unwrap();

            let mi = maw.item.unwrap().clone();

            assert_eq!(
                mi.item,
                RawDelimitedBlock {
                    content: Content {
                        original: Span {
                            data: "",
                            line: 2,
                            col: 1,
                            offset: 5,
                        },
                        rendered: "",
                    },
                    content_model: ContentModel::Raw,
                    context: "comment",
                    source: Span {
                        data: "////\n////",
                        line: 1,
                        col: 1,
                        offset: 0,
                    },
                    title_source: None,
                    title: None,
                    caption: None,
                    number: None,
                    anchor: None,
                    anchor_reftext: None,
                    attrlist: None,
                    substitution_group: SubstitutionGroup::None,
                }
            );

            assert_eq!(mi.item.content_model(), ContentModel::Raw);
            assert_eq!(mi.item.rendered_content().unwrap(), "");
            assert_eq!(mi.item.raw_context().as_ref(), "comment");
            assert_eq!(mi.item.resolved_context().as_ref(), "comment");
            assert!(mi.item.declared_style().is_none());
            assert!(mi.item.content().is_empty());
            assert!(mi.item.id().is_none());
            assert!(mi.item.roles().is_empty());
            assert!(mi.item.options().is_empty());
            assert!(mi.item.title_source().is_none());
            assert!(mi.item.title().is_none());
            assert!(mi.item.anchor().is_none());
            assert!(mi.item.anchor_reftext().is_none());
            assert!(mi.item.attrlist().is_none());
            assert_eq!(mi.item.substitution_group(), SubstitutionGroup::None);
        }

        #[test]
        fn multiple_lines() {
            let mut parser = Parser::default();

            let maw = crate::blocks::RawDelimitedBlock::parse(
                &BlockMetadata::new("////\nline1  \nline2\n////"),
                &mut parser,
            )
            .unwrap();

            let mi = maw.item.unwrap().clone();

            assert_eq!(
                mi.item,
                RawDelimitedBlock {
                    content: Content {
                        original: Span {
                            data: "line1  \nline2",
                            line: 2,
                            col: 1,
                            offset: 5,
                        },
                        rendered: "line1  \nline2",
                    },
                    content_model: ContentModel::Raw,
                    context: "comment",
                    source: Span {
                        data: "////\nline1  \nline2\n////",
                        line: 1,
                        col: 1,
                        offset: 0,
                    },
                    title_source: None,
                    title: None,
                    caption: None,
                    number: None,
                    anchor: None,
                    anchor_reftext: None,
                    attrlist: None,
                    substitution_group: SubstitutionGroup::None,
                }
            );

            assert_eq!(mi.item.content_model(), ContentModel::Raw);
            assert_eq!(mi.item.rendered_content().unwrap(), "line1  \nline2");
            assert_eq!(mi.item.raw_context().as_ref(), "comment");
            assert_eq!(mi.item.resolved_context().as_ref(), "comment");
            assert!(mi.item.declared_style().is_none());
            assert!(mi.item.id().is_none());
            assert!(mi.item.roles().is_empty());
            assert!(mi.item.options().is_empty());
            assert!(mi.item.title_source().is_none());
            assert!(mi.item.title().is_none());
            assert!(mi.item.anchor().is_none());
            assert!(mi.item.anchor_reftext().is_none());
            assert!(mi.item.attrlist().is_none());
            assert_eq!(mi.item.substitution_group(), SubstitutionGroup::None);

            assert_eq!(
                mi.item.content(),
                Content {
                    original: Span {
                        data: "line1  \nline2",
                        line: 2,
                        col: 1,
                        offset: 5,
                    },
                    rendered: "line1  \nline2",
                }
            );
        }

        #[test]
        fn ignores_delimiter_prefix() {
            let mut parser = Parser::default();

            let maw = crate::blocks::RawDelimitedBlock::parse(
                &BlockMetadata::new("////\nline1  \n/////\nline2\n////"),
                &mut parser,
            )
            .unwrap();

            let mi = maw.item.unwrap().clone();

            assert_eq!(
                mi.item,
                RawDelimitedBlock {
                    content: Content {
                        original: Span {
                            data: "line1  \n/////\nline2",
                            line: 2,
                            col: 1,
                            offset: 5,
                        },
                        rendered: "line1  \n/////\nline2",
                    },
                    content_model: ContentModel::Raw,
                    context: "comment",
                    source: Span {
                        data: "////\nline1  \n/////\nline2\n////",
                        line: 1,
                        col: 1,
                        offset: 0,
                    },
                    title_source: None,
                    title: None,
                    caption: None,
                    number: None,
                    anchor: None,
                    anchor_reftext: None,
                    attrlist: None,
                    substitution_group: SubstitutionGroup::None,
                }
            );

            assert_eq!(mi.item.content_model(), ContentModel::Raw);
            assert_eq!(mi.item.raw_context().as_ref(), "comment");
            assert_eq!(mi.item.resolved_context().as_ref(), "comment");
            assert!(mi.item.declared_style().is_none());
            assert!(mi.item.id().is_none());
            assert!(mi.item.roles().is_empty());
            assert!(mi.item.options().is_empty());
            assert!(mi.item.title_source().is_none());
            assert!(mi.item.title().is_none());
            assert!(mi.item.anchor().is_none());
            assert!(mi.item.anchor_reftext().is_none());
            assert!(mi.item.attrlist().is_none());
            assert_eq!(mi.item.substitution_group(), SubstitutionGroup::None);

            assert_eq!(
                mi.item.content(),
                Content {
                    original: Span {
                        data: "line1  \n/////\nline2",
                        line: 2,
                        col: 1,
                        offset: 5,
                    },
                    rendered: "line1  \n/////\nline2",
                }
            );
        }

        #[test]
        fn no_panic_for_utf8_code_point_using_more_than_one_byte() {
            let mut parser = Parser::default();
            assert!(
                crate::blocks::RawDelimitedBlock::parse(&BlockMetadata::new("///😀"), &mut parser)
                    .is_none()
            );
        }
    }

    mod example {
        use crate::{blocks::metadata::BlockMetadata, tests::prelude::*};

        #[test]
        fn empty() {
            let mut parser = Parser::default();
            assert!(
                crate::blocks::RawDelimitedBlock::parse(
                    &BlockMetadata::new("====\n===="),
                    &mut parser
                )
                .is_none()
            );
        }

        #[test]
        fn multiple_lines() {
            let mut parser = Parser::default();
            assert!(
                crate::blocks::RawDelimitedBlock::parse(
                    &BlockMetadata::new("====\nline1  \nline2\n===="),
                    &mut parser
                )
                .is_none()
            );
        }
    }

    mod listing {
        use crate::{
            blocks::{ContentModel, metadata::BlockMetadata},
            content::SubstitutionStep,
            tests::prelude::*,
        };

        #[test]
        fn empty() {
            let mut parser = Parser::default();

            let maw = crate::blocks::RawDelimitedBlock::parse(
                &BlockMetadata::new("----\n----"),
                &mut parser,
            )
            .unwrap();

            let mi = maw.item.unwrap().clone();

            assert_eq!(
                mi.item,
                RawDelimitedBlock {
                    content: Content {
                        original: Span {
                            data: "",
                            line: 2,
                            col: 1,
                            offset: 5,
                        },
                        rendered: "",
                    },
                    content_model: ContentModel::Verbatim,
                    context: "listing",
                    source: Span {
                        data: "----\n----",
                        line: 1,
                        col: 1,
                        offset: 0,
                    },
                    title_source: None,
                    title: None,
                    caption: None,
                    number: None,
                    anchor: None,
                    anchor_reftext: None,
                    attrlist: None,
                    substitution_group: SubstitutionGroup::Verbatim,
                }
            );

            assert_eq!(mi.item.content_model(), ContentModel::Verbatim);
            assert_eq!(mi.item.raw_context().as_ref(), "listing");
            assert_eq!(mi.item.resolved_context().as_ref(), "listing");
            assert!(mi.item.declared_style().is_none());
            assert!(mi.item.content().is_empty());
            assert!(mi.item.id().is_none());
            assert!(mi.item.roles().is_empty());
            assert!(mi.item.options().is_empty());
            assert!(mi.item.title_source().is_none());
            assert!(mi.item.title().is_none());
            assert!(mi.item.anchor().is_none());
            assert!(mi.item.anchor_reftext().is_none());
            assert!(mi.item.attrlist().is_none());
            assert_eq!(mi.item.substitution_group(), SubstitutionGroup::Verbatim);
        }

        #[test]
        fn multiple_lines() {
            let mut parser = Parser::default();

            let maw = crate::blocks::RawDelimitedBlock::parse(
                &BlockMetadata::new("----\nline1  \nline2\n----"),
                &mut parser,
            )
            .unwrap();

            let mi = maw.item.unwrap().clone();

            assert_eq!(
                mi.item,
                RawDelimitedBlock {
                    content: Content {
                        original: Span {
                            data: "line1  \nline2",
                            line: 2,
                            col: 1,
                            offset: 5,
                        },
                        rendered: "line1  \nline2",
                    },
                    content_model: ContentModel::Verbatim,
                    context: "listing",
                    source: Span {
                        data: "----\nline1  \nline2\n----",
                        line: 1,
                        col: 1,
                        offset: 0,
                    },
                    title_source: None,
                    title: None,
                    caption: None,
                    number: None,
                    anchor: None,
                    anchor_reftext: None,
                    attrlist: None,
                    substitution_group: SubstitutionGroup::Verbatim,
                }
            );

            assert_eq!(mi.item.content_model(), ContentModel::Verbatim);
            assert_eq!(mi.item.raw_context().as_ref(), "listing");
            assert_eq!(mi.item.resolved_context().as_ref(), "listing");
            assert!(mi.item.declared_style().is_none());
            assert!(mi.item.id().is_none());
            assert!(mi.item.roles().is_empty());
            assert!(mi.item.options().is_empty());
            assert!(mi.item.title_source().is_none());
            assert!(mi.item.title().is_none());
            assert!(mi.item.anchor().is_none());
            assert!(mi.item.anchor_reftext().is_none());
            assert!(mi.item.attrlist().is_none());
            assert_eq!(mi.item.substitution_group(), SubstitutionGroup::Verbatim);

            assert_eq!(
                mi.item.content(),
                Content {
                    original: Span {
                        data: "line1  \nline2",
                        line: 2,
                        col: 1,
                        offset: 5,
                    },
                    rendered: "line1  \nline2",
                }
            );
        }

        #[test]
        fn overrides_sub_group_via_subs_attribute() {
            let mut parser = Parser::default();

            let maw = crate::blocks::RawDelimitedBlock::parse(
                &BlockMetadata::new("[subs=quotes]\n----\nline1 < *line2*\n----"),
                &mut parser,
            )
            .unwrap();

            let mi = maw.item.unwrap().clone();

            assert_eq!(
                mi.item,
                RawDelimitedBlock {
                    content: Content {
                        original: Span {
                            data: "line1 < *line2*",
                            line: 3,
                            col: 1,
                            offset: 19,
                        },
                        rendered: "line1 < <strong>line2</strong>",
                    },
                    content_model: ContentModel::Verbatim,
                    context: "listing",
                    source: Span {
                        data: "[subs=quotes]\n----\nline1 < *line2*\n----",
                        line: 1,
                        col: 1,
                        offset: 0,
                    },
                    title_source: None,
                    title: None,
                    caption: None,
                    number: None,
                    anchor: None,
                    anchor_reftext: None,
                    attrlist: Some(Attrlist {
                        attributes: &[ElementAttribute {
                            name: Some("subs"),
                            value: "quotes",
                            shorthand_items: &[],
                        },],
                        anchor: None,
                        source: Span {
                            data: "subs=quotes",
                            line: 1,
                            col: 2,
                            offset: 1,
                        },
                    },),
                    substitution_group: SubstitutionGroup::Custom(vec![SubstitutionStep::Quotes]),
                }
            );

            assert_eq!(mi.item.content_model(), ContentModel::Verbatim);
            assert_eq!(mi.item.raw_context().as_ref(), "listing");
            assert_eq!(mi.item.resolved_context().as_ref(), "listing");
            assert!(mi.item.declared_style().is_none());
            assert!(mi.item.id().is_none());
            assert!(mi.item.roles().is_empty());
            assert!(mi.item.options().is_empty());
            assert!(mi.item.title_source().is_none());
            assert!(mi.item.title().is_none());
            assert!(mi.item.anchor().is_none());
            assert!(mi.item.anchor_reftext().is_none());

            assert_eq!(
                mi.item.attrlist().unwrap(),
                Attrlist {
                    attributes: &[ElementAttribute {
                        name: Some("subs"),
                        value: "quotes",
                        shorthand_items: &[],
                    },],
                    anchor: None,
                    source: Span {
                        data: "subs=quotes",
                        line: 1,
                        col: 2,
                        offset: 1,
                    },
                }
            );

            assert_eq!(
                mi.item.substitution_group(),
                SubstitutionGroup::Custom(vec![SubstitutionStep::Quotes])
            );

            assert_eq!(
                mi.item.content(),
                Content {
                    original: Span {
                        data: "line1 < *line2*",
                        line: 3,
                        col: 1,
                        offset: 19,
                    },
                    rendered: "line1 < <strong>line2</strong>",
                }
            );
        }

        #[test]
        fn ignores_delimiter_prefix() {
            let mut parser = Parser::default();

            let maw = crate::blocks::RawDelimitedBlock::parse(
                &BlockMetadata::new("----\nline1  \n-----\nline2\n----"),
                &mut parser,
            )
            .unwrap();

            let mi = maw.item.unwrap().clone();

            assert_eq!(
                mi.item,
                RawDelimitedBlock {
                    content: Content {
                        original: Span {
                            data: "line1  \n-----\nline2",
                            line: 2,
                            col: 1,
                            offset: 5,
                        },
                        rendered: "line1  \n-----\nline2",
                    },
                    content_model: ContentModel::Verbatim,
                    context: "listing",
                    source: Span {
                        data: "----\nline1  \n-----\nline2\n----",
                        line: 1,
                        col: 1,
                        offset: 0,
                    },
                    title_source: None,
                    title: None,
                    caption: None,
                    number: None,
                    anchor: None,
                    anchor_reftext: None,
                    attrlist: None,
                    substitution_group: SubstitutionGroup::Verbatim,
                }
            );

            assert_eq!(mi.item.content_model(), ContentModel::Verbatim);
            assert_eq!(mi.item.raw_context().as_ref(), "listing");
            assert_eq!(mi.item.resolved_context().as_ref(), "listing");
            assert!(mi.item.declared_style().is_none());
            assert!(mi.item.id().is_none());
            assert!(mi.item.roles().is_empty());
            assert!(mi.item.options().is_empty());
            assert!(mi.item.title_source().is_none());
            assert!(mi.item.title().is_none());
            assert!(mi.item.anchor().is_none());
            assert!(mi.item.anchor_reftext().is_none());
            assert!(mi.item.attrlist().is_none());
            assert_eq!(mi.item.substitution_group(), SubstitutionGroup::Verbatim);

            assert_eq!(
                mi.item.content(),
                Content {
                    original: Span {
                        data: "line1  \n-----\nline2",
                        line: 2,
                        col: 1,
                        offset: 5,
                    },
                    rendered: "line1  \n-----\nline2",
                }
            );

            assert_eq!(
                mi.item.content(),
                Content {
                    original: Span {
                        data: "line1  \n-----\nline2",
                        line: 2,
                        col: 1,
                        offset: 5,
                    },
                    rendered: "line1  \n-----\nline2",
                }
            );
        }
    }

    mod sidebar {
        use crate::{blocks::metadata::BlockMetadata, tests::prelude::*};

        #[test]
        fn empty() {
            let mut parser = Parser::default();
            assert!(
                crate::blocks::RawDelimitedBlock::parse(
                    &BlockMetadata::new("****\n****"),
                    &mut parser
                )
                .is_none()
            );
        }

        #[test]
        fn multiple_lines() {
            let mut parser = Parser::default();
            assert!(
                crate::blocks::RawDelimitedBlock::parse(
                    &BlockMetadata::new("****\nline1  \nline2\n****"),
                    &mut parser
                )
                .is_none()
            );
        }
    }

    mod table {
        use crate::{blocks::metadata::BlockMetadata, tests::prelude::*};

        #[test]
        fn empty() {
            let mut parser = Parser::default();
            assert!(
                crate::blocks::RawDelimitedBlock::parse(
                    &BlockMetadata::new("|===\n|==="),
                    &mut parser
                )
                .is_none()
            );

            let mut parser = Parser::default();
            assert!(
                crate::blocks::RawDelimitedBlock::parse(
                    &BlockMetadata::new(",===\n,==="),
                    &mut parser
                )
                .is_none()
            );

            let mut parser = Parser::default();
            assert!(
                crate::blocks::RawDelimitedBlock::parse(
                    &BlockMetadata::new(":===\n:==="),
                    &mut parser
                )
                .is_none()
            );

            let mut parser = Parser::default();
            assert!(
                crate::blocks::RawDelimitedBlock::parse(
                    &BlockMetadata::new("!===\n!==="),
                    &mut parser
                )
                .is_none()
            );
        }

        #[test]
        fn multiple_lines() {
            let mut parser = Parser::default();
            assert!(
                crate::blocks::RawDelimitedBlock::parse(
                    &BlockMetadata::new("|===\nline1  \nline2\n|==="),
                    &mut parser
                )
                .is_none()
            );

            let mut parser = Parser::default();
            assert!(
                crate::blocks::RawDelimitedBlock::parse(
                    &BlockMetadata::new(",===\nline1  \nline2\n,==="),
                    &mut parser
                )
                .is_none()
            );

            let mut parser = Parser::default();
            assert!(
                crate::blocks::RawDelimitedBlock::parse(
                    &BlockMetadata::new(":===\nline1  \nline2\n:==="),
                    &mut parser
                )
                .is_none()
            );

            let mut parser = Parser::default();
            assert!(
                crate::blocks::RawDelimitedBlock::parse(
                    &BlockMetadata::new("!===\nline1  \nline2\n!==="),
                    &mut parser
                )
                .is_none()
            );
        }
    }

    mod pass {
        use crate::{
            blocks::{ContentModel, metadata::BlockMetadata},
            tests::prelude::*,
        };

        #[test]
        fn empty() {
            let mut parser = Parser::default();
            let maw = crate::blocks::RawDelimitedBlock::parse(
                &BlockMetadata::new("++++\n++++"),
                &mut parser,
            )
            .unwrap();

            let mi = maw.item.unwrap().clone();

            assert_eq!(
                mi.item,
                RawDelimitedBlock {
                    content: Content {
                        original: Span {
                            data: "",
                            line: 2,
                            col: 1,
                            offset: 5,
                        },
                        rendered: "",
                    },
                    content_model: ContentModel::Raw,
                    context: "pass",
                    source: Span {
                        data: "++++\n++++",
                        line: 1,
                        col: 1,
                        offset: 0,
                    },
                    title_source: None,
                    title: None,
                    caption: None,
                    number: None,
                    anchor: None,
                    anchor_reftext: None,
                    attrlist: None,
                    substitution_group: SubstitutionGroup::Pass,
                }
            );

            assert_eq!(mi.item.content_model(), ContentModel::Raw);
            assert_eq!(mi.item.raw_context().as_ref(), "pass");
            assert_eq!(mi.item.resolved_context().as_ref(), "pass");
            assert!(mi.item.declared_style().is_none());
            assert!(mi.item.content().is_empty());
            assert!(mi.item.id().is_none());
            assert!(mi.item.roles().is_empty());
            assert!(mi.item.options().is_empty());
            assert!(mi.item.title_source().is_none());
            assert!(mi.item.title().is_none());
            assert!(mi.item.anchor().is_none());
            assert!(mi.item.anchor_reftext().is_none());
            assert!(mi.item.attrlist().is_none());
            assert_eq!(mi.item.substitution_group(), SubstitutionGroup::Pass);
        }

        #[test]
        fn multiple_lines() {
            let mut parser = Parser::default();

            let maw = crate::blocks::RawDelimitedBlock::parse(
                &BlockMetadata::new("++++\nline1  \nline2\n++++"),
                &mut parser,
            )
            .unwrap();

            let mi = maw.item.unwrap().clone();

            assert_eq!(
                mi.item,
                RawDelimitedBlock {
                    content: Content {
                        original: Span {
                            data: "line1  \nline2",
                            line: 2,
                            col: 1,
                            offset: 5,
                        },
                        rendered: "line1  \nline2",
                    },
                    content_model: ContentModel::Raw,
                    context: "pass",
                    source: Span {
                        data: "++++\nline1  \nline2\n++++",
                        line: 1,
                        col: 1,
                        offset: 0,
                    },
                    title_source: None,
                    title: None,
                    caption: None,
                    number: None,
                    anchor: None,
                    anchor_reftext: None,
                    attrlist: None,
                    substitution_group: SubstitutionGroup::Pass,
                }
            );

            assert_eq!(mi.item.content_model(), ContentModel::Raw);
            assert_eq!(mi.item.raw_context().as_ref(), "pass");
            assert_eq!(mi.item.resolved_context().as_ref(), "pass");
            assert!(mi.item.declared_style().is_none());
            assert!(mi.item.id().is_none());
            assert!(mi.item.roles().is_empty());
            assert!(mi.item.options().is_empty());
            assert!(mi.item.title_source().is_none());
            assert!(mi.item.title().is_none());
            assert!(mi.item.anchor().is_none());
            assert!(mi.item.anchor_reftext().is_none());
            assert!(mi.item.attrlist().is_none());
            assert_eq!(mi.item.substitution_group(), SubstitutionGroup::Pass);

            assert_eq!(
                mi.item.content(),
                Content {
                    original: Span {
                        data: "line1  \nline2",
                        line: 2,
                        col: 1,
                        offset: 5,
                    },
                    rendered: "line1  \nline2",
                }
            );
        }

        #[test]
        fn ignores_delimiter_prefix() {
            let mut parser = Parser::default();

            let maw = crate::blocks::RawDelimitedBlock::parse(
                &BlockMetadata::new("++++\nline1  \n+++++\nline2\n++++"),
                &mut parser,
            )
            .unwrap();

            let mi = maw.item.unwrap().clone();

            assert_eq!(
                mi.item,
                RawDelimitedBlock {
                    content: Content {
                        original: Span {
                            data: "line1  \n+++++\nline2",
                            line: 2,
                            col: 1,
                            offset: 5,
                        },
                        rendered: "line1  \n+++++\nline2",
                    },
                    content_model: ContentModel::Raw,
                    context: "pass",
                    source: Span {
                        data: "++++\nline1  \n+++++\nline2\n++++",
                        line: 1,
                        col: 1,
                        offset: 0,
                    },
                    title_source: None,
                    title: None,
                    caption: None,
                    number: None,
                    anchor: None,
                    anchor_reftext: None,
                    attrlist: None,
                    substitution_group: SubstitutionGroup::Pass,
                }
            );

            assert_eq!(mi.item.content_model(), ContentModel::Raw);
            assert_eq!(mi.item.raw_context().as_ref(), "pass");
            assert_eq!(mi.item.resolved_context().as_ref(), "pass");
            assert!(mi.item.declared_style().is_none());
            assert!(mi.item.id().is_none());
            assert!(mi.item.roles().is_empty());
            assert!(mi.item.options().is_empty());
            assert!(mi.item.title_source().is_none());
            assert!(mi.item.title().is_none());
            assert!(mi.item.anchor().is_none());
            assert!(mi.item.anchor_reftext().is_none());
            assert!(mi.item.attrlist().is_none());
            assert_eq!(mi.item.substitution_group(), SubstitutionGroup::Pass);

            assert_eq!(
                mi.item.content(),
                Content {
                    original: Span {
                        data: "line1  \n+++++\nline2",
                        line: 2,
                        col: 1,
                        offset: 5,
                    },
                    rendered: "line1  \n+++++\nline2",
                }
            );
        }
    }

    mod stem {
        use crate::{blocks::ContentModel, tests::prelude::*};

        /// A `[stem]` passthrough block becomes a `stem` block whose expression
        /// has only the special characters substitution applied. The notation's
        /// math delimiters are added by the converter at render time, so they
        /// do not appear in the parsed content.
        #[test]
        fn stem_style_block() {
            let doc = Parser::default().parse("[stem]\n++++\na < b\n++++");
            let block = doc.child_blocks().next().unwrap();

            assert_eq!(block.content_model(), ContentModel::Raw);
            assert_eq!(block.raw_context().as_ref(), "stem");
            assert_eq!(block.resolved_context().as_ref(), "stem");
            assert_eq!(block.declared_style(), Some("stem"));
            assert_eq!(block.rendered_content(), Some("a &lt; b"));
            assert_eq!(block.substitution_group(), SubstitutionGroup::Stem);
            assert!(doc.warnings().next().is_none());
        }

        #[test]
        fn asciimath_style_block() {
            let doc = Parser::default().parse("[asciimath]\n++++\nx^2\n++++");
            let block = doc.child_blocks().next().unwrap();

            assert_eq!(block.raw_context().as_ref(), "stem");
            assert_eq!(block.declared_style(), Some("asciimath"));
            assert_eq!(block.rendered_content(), Some("x^2"));
        }

        #[test]
        fn latexmath_style_block() {
            let doc = Parser::default().parse("[latexmath]\n++++\nC = \\alpha\n++++");
            let block = doc.child_blocks().next().unwrap();

            assert_eq!(block.raw_context().as_ref(), "stem");
            assert_eq!(block.declared_style(), Some("latexmath"));
            assert_eq!(block.rendered_content(), Some(r"C = \alpha"));
        }

        /// Without a STEM style, a `++++` block remains a `pass` block with no
        /// substitutions applied.
        #[test]
        fn unstyled_block_is_still_pass() {
            let doc = Parser::default().parse("++++\na < b\n++++");
            let block = doc.child_blocks().next().unwrap();

            assert_eq!(block.raw_context().as_ref(), "pass");
            assert_eq!(block.rendered_content(), Some("a < b"));
            assert_eq!(block.substitution_group(), SubstitutionGroup::Pass);
        }

        /// An explicit `subs` attribute still overrides a STEM block's default
        /// substitution group.
        #[test]
        fn subs_attribute_overrides_stem_default() {
            let doc = Parser::default().parse("[stem,subs=none]\n++++\na < b\n++++");
            let block = doc.child_blocks().next().unwrap();

            assert_eq!(block.raw_context().as_ref(), "stem");
            assert_eq!(block.rendered_content(), Some("a < b"));
            assert_eq!(block.substitution_group(), SubstitutionGroup::None);
        }
    }

    /// A modified substitution list drops `callouts` when the block's text has
    /// no callout, as Asciidoctor's parser does (issue #1583).
    mod unused_callouts {
        use crate::{content::SubstitutionStep, tests::prelude::*};

        #[test]
        fn literal_block_without_callouts_drops_the_step() {
            let doc = Parser::default().parse("[subs=\"+macros\"]\n....\na < b\n....\n");
            let block = doc.child_blocks().next().unwrap();

            assert_eq!(
                block.substitution_group(),
                SubstitutionGroup::Custom(vec![
                    SubstitutionStep::SpecialCharacters,
                    SubstitutionStep::Macros,
                ])
            );
            assert_eq!(block.rendered_content(), Some("a &lt; b"));
        }

        #[test]
        fn listing_block_with_a_callout_keeps_the_step() {
            let doc = Parser::default().parse("[subs=\"+macros\"]\n----\nputs 1 # <1>\n----\n");
            let block = doc.child_blocks().next().unwrap();

            assert_eq!(
                block.substitution_group(),
                SubstitutionGroup::Custom(vec![
                    SubstitutionStep::SpecialCharacters,
                    SubstitutionStep::Callouts,
                    SubstitutionStep::Macros,
                ])
            );
            assert!(
                block
                    .rendered_content()
                    .unwrap()
                    .contains("class=\"conum\"")
            );
        }

        #[test]
        fn explicit_callouts_list_without_callouts_drops_the_step() {
            let doc = Parser::default().parse("[subs=\"callouts,quotes\"]\n....\n*a*\n....\n");
            let block = doc.child_blocks().next().unwrap();

            assert_eq!(
                block.substitution_group(),
                SubstitutionGroup::Custom(vec![SubstitutionStep::Quotes])
            );
        }

        #[test]
        fn unmodified_verbatim_group_is_kept() {
            let doc = Parser::default().parse("....\na < b\n....\n");
            let block = doc.child_blocks().next().unwrap();

            assert_eq!(block.substitution_group(), SubstitutionGroup::Verbatim);
        }
    }

    mod crlf_line_endings {
        use crate::{
            Parser,
            blocks::{FindBlocks, IsBlock, RawDelimitedBlock, metadata::BlockMetadata},
            content::Content,
        };

        fn parse_content(source: &str) -> Content<'_> {
            let mut parser = Parser::default();
            let maw = RawDelimitedBlock::parse(&BlockMetadata::new(source), &mut parser).unwrap();
            maw.item.unwrap().item.content().clone()
        }

        #[test]
        fn listing() {
            let content = parse_content("----\r\nline1\r\nline2\r\n----\r\n");
            assert_eq!(content.original().data(), "line1\r\nline2");
            assert_eq!(content.rendered(), "line1\nline2");
        }

        #[test]
        fn literal() {
            let content = parse_content("....\r\nline1\r\n\r\nline2\r\n....\r\n");
            assert_eq!(content.rendered(), "line1\n\nline2");
        }

        #[test]
        fn fenced_code() {
            let content = parse_content("```ruby\r\nputs 1\r\nputs 2\r\n```\r\n");
            assert_eq!(content.rendered(), "puts 1\nputs 2");
        }

        #[test]
        fn pass() {
            let content = parse_content("++++\r\n<b>a</b>\r\n<i>b</i>\r\n++++\r\n");
            assert_eq!(content.rendered(), "<b>a</b>\n<i>b</i>");
        }

        #[test]
        fn comment() {
            let content = parse_content("////\r\nline1\r\nline2\r\n////\r\n");
            assert_eq!(content.rendered(), "line1\nline2");
        }

        #[test]
        fn with_indent_adjustment() {
            let mut parser = Parser::default();
            let doc = parser.parse("[indent=1]\r\n----\r\n    a\r\n      b\r\n----\r\n");
            let block = doc.child_blocks().next().unwrap();
            assert_eq!(block.rendered_content(), Some(" a\n   b"));
        }

        #[test]
        fn unterminated() {
            let content = parse_content("----\r\nline1\r\nline2\r");
            assert_eq!(content.rendered(), "line1\nline2");
        }

        #[test]
        fn keeps_carriage_return_within_line() {
            let content = parse_content("----\r\na\rb\r\n----\r\n");
            assert_eq!(content.rendered(), "a\rb");
        }

        #[test]
        fn keeps_carriage_return_before_line_ending() {
            // Each line loses exactly one line ending, including the last line,
            // whose `\r\n` precedes the closing delimiter.
            let content = parse_content("++++\r\nfirst\r\r\nlast\r\r\n++++\r\n");
            assert_eq!(content.rendered(), "first\r\nlast\r");
        }

        #[test]
        fn unterminated_keeps_carriage_return_before_line_ending() {
            let content = parse_content("----\r\nline1\r\r\n");
            assert_eq!(content.rendered(), "line1\r");
        }

        #[test]
        fn lf_content_is_borrowed() {
            assert!(matches!(
                crate::blocks::parse_utils::normalize_line_endings("a\nb\n"),
                std::borrow::Cow::Borrowed("a\nb")
            ));
        }
    }

    mod quote {
        use crate::{blocks::metadata::BlockMetadata, tests::prelude::*};

        #[test]
        fn empty() {
            let mut parser = Parser::default();
            assert!(
                crate::blocks::RawDelimitedBlock::parse(
                    &BlockMetadata::new("____\n____"),
                    &mut parser
                )
                .is_none()
            );
        }

        #[test]
        fn multiple_lines() {
            let mut parser = Parser::default();
            assert!(
                crate::blocks::RawDelimitedBlock::parse(
                    &BlockMetadata::new("____\nline1  \nline2\n____"),
                    &mut parser
                )
                .is_none()
            );
        }
    }
}
