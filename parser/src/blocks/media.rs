use crate::{
    HasSpan, Parser, Span,
    attributes::{Attrlist, AttrlistContext},
    blocks::{
        ChildBlocks, CommonMetadata, ContentModel, IsBlock, IsBlockSealed, caption, macro_attrlist,
        metadata::{BlockMetadata, title_from_attribute},
    },
    content::{
        Content, SubstitutionGroup, SubstitutionStep, substitute_attributes_in_macro_target,
    },
    span::MatchedItem,
    strings::CowStr,
    warnings::{MatchAndWarnings, Warning, WarningKind},
};

/// A media block is used to represent an image, video, or audio block macro.
#[derive(Clone, Eq, Hash, PartialEq)]
pub struct MediaBlock<'src> {
    kind: MediaType,
    target: Span<'src>,
    resolved_target: CowStr<'src>,
    imagesdir: Option<String>,

    /// The alt text of an image. Until [`resolve_target`](Self::resolve_target)
    /// resolves it, this is the first positional attribute above the macro (see
    /// [`BlockMetadata::first_positional`]), which it may come from.
    alt: Option<String>,

    macro_attrlist: Attrlist<'src>,
    source: Span<'src>,
    meta: CommonMetadata<'src>,
}

impl std::fmt::Debug for MediaBlock<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MediaBlock")
            .field("kind", &self.kind)
            .field("target", &self.target)
            .field("resolved_target", &self.resolved_target)
            .field("imagesdir", &self.imagesdir)
            .field("alt", &self.alt)
            .field("macro_attrlist", &self.macro_attrlist)
            .field("source", &self.source)
            .field("title_source", &self.meta.title_source())
            .field("title", &self.meta.title())
            .field("caption", &self.meta.caption())
            .field("number", &self.meta.number())
            .field("anchor", &self.meta.anchor())
            .field("anchor_reftext", &self.meta.anchor_reftext())
            .field("attrlist", &self.meta.attrlist())
            .finish()
    }
}

/// Outcome of resolving attribute references in a media block's target via
/// [`MediaBlock::resolve_target`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum TargetResolution {
    /// The target was resolved and stored; the block should be kept.
    Keep,

    /// The target referenced a missing attribute under
    /// `attribute-missing=drop-line`, so the entire block should be dropped.
    Drop,
}

/// A media type may be one of three different types.
///
/// This enum is `non_exhaustive`: further media types may be recognized as the
/// parser grows, so a host matching on it needs a catch-all arm.
#[derive(Clone, Copy, Eq, Hash, PartialEq)]
#[non_exhaustive]
pub enum MediaType {
    /// Still image
    Image,

    /// Video
    Video,

    /// Audio
    Audio,
}

impl std::fmt::Debug for MediaType {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            MediaType::Image => write!(f, "MediaType::Image"),
            MediaType::Video => write!(f, "MediaType::Video"),
            MediaType::Audio => write!(f, "MediaType::Audio"),
        }
    }
}

impl<'src> MediaBlock<'src> {
    /// Returns a document-order iterator over this block's direct child blocks.
    ///
    /// A media block (image, audio, or video) never has child blocks, so this
    /// iterator is always empty. See [`FindBlocks`](crate::blocks::FindBlocks)
    /// to search from a [`Block`](crate::blocks::Block) or
    /// [`Document`](crate::Document).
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

    pub(crate) fn parse(
        metadata: &BlockMetadata<'src>,
        parser: &mut Parser,
    ) -> MatchAndWarnings<'src, Option<MatchedItem<'src, Self>>> {
        let line = metadata.block_start.take_normalized_line();

        // Line must end with `]`; otherwise, it's not a block macro.
        if !line.item.ends_with(']') {
            return MatchAndWarnings {
                item: None,
                warnings: vec![],
            };
        }

        let Some(name) = line.item.take_block_macro_name() else {
            return MatchAndWarnings {
                item: None,
                warnings: vec![],
            };
        };

        let kind = match name.item.data() {
            "image" => MediaType::Image,
            "video" => MediaType::Video,
            "audio" => MediaType::Audio,
            _ => {
                return MatchAndWarnings {
                    item: None,
                    warnings: vec![],
                };
            }
        };

        let Some(colons) = name.after.take_prefix("::") else {
            return MatchAndWarnings {
                item: None,
                warnings: vec![Warning::new(name.after, WarningKind::MacroMissingSeparator)],
            };
        };

        // The target field must exist and be non-empty.
        let target = colons.after.take_while(|c| c != '[');

        if target.item.is_empty() {
            return MatchAndWarnings {
                item: None,
                warnings: vec![Warning::new(
                    target.after,
                    WarningKind::MediaMacroMissingTarget,
                )],
            };
        }

        // Asciidoctor's block-macro regex requires the target to begin and end
        // with a non-space character. A target with leading or trailing
        // whitespace is not recognized as a block macro at all; the line falls
        // through to be parsed as a description list or paragraph instead.
        // Reject it here (with no warning) so it is not mistaken for a
        // media block.
        let target_data = target.item.data();

        if target_data.starts_with(char::is_whitespace)
            || target_data.ends_with(char::is_whitespace)
        {
            return MatchAndWarnings {
                item: None,
                warnings: vec![],
            };
        }

        let Some(open_brace) = target.after.take_prefix("[") else {
            return MatchAndWarnings {
                item: None,
                warnings: vec![Warning::new(
                    target.after,
                    WarningKind::MacroMissingAttributeList,
                )],
            };
        };

        let attrlist = open_brace.after.slice(0..open_brace.after.len() - 1);

        // Note that we already checked that this line ends with a close brace.

        let macro_attrlist = Attrlist::parse(attrlist, parser, AttrlistContext::Macro);
        let warnings = macro_attrlist.warnings;
        let macro_attrlist = macro_attrlist.item.item;

        // As in Asciidoctor, an audio macro has no positional attributes.
        let macro_attrlist = match kind {
            MediaType::Image | MediaType::Video => macro_attrlist.with_resolved_dimensions(),
            MediaType::Audio => macro_attrlist,
        };

        let source: Span = metadata.source.trim_remainder(line.after);
        let source = source.slice(0..source.trim().len());

        // As in Asciidoctor, which merges the macro's attributes into the
        // block's, a `title=` inside the macro's brackets titles the block,
        // winning over a `.Title` line or a `title=` above it.
        let mut meta = CommonMetadata::from_metadata(metadata);

        if let Some((value, value_is_substituted)) = macro_attrlist.title_attribute() {
            meta = meta.with_title(title_from_attribute(
                value,
                value_is_substituted,
                line.item,
                parser,
            ));
        }

        MatchAndWarnings {
            item: Some(MatchedItem {
                item: Self {
                    kind,
                    target: target.item,

                    // Attribute references in the target are resolved later, in
                    // `resolve_target` (which also decides whether a missing
                    // reference should drop the whole block); until then, the
                    // resolved target mirrors the raw target verbatim.
                    resolved_target: target.item.data().into(),

                    // Captured in `resolve_target` too, once the block is
                    // known to be kept.
                    imagesdir: None,

                    // The alt text depends on the resolved target (an alt
                    // auto-generated from its base name), so it is computed
                    // alongside it, in `resolve_target`, from this and the
                    // attribute lists.
                    alt: metadata
                        .first_positional
                        .as_ref()
                        .filter(|_| kind == MediaType::Image)
                        .map(|text| text.to_string()),
                    macro_attrlist,
                    source,

                    // The caption (and its number) is assigned later, in
                    // `assign_caption`, which the caller invokes only once the
                    // block survives `resolve_target`. Assigning it here would
                    // consume the `figure-number` counter even for an image
                    // that is then dropped under `attribute-missing=drop-line`,
                    // leaving a gap in the figure numbering.
                    meta,
                },

                after: line.after.discard_empty_lines(),
            }),
            warnings,
        }
    }

    /// Return a [`Span`] describing the macro name.
    pub fn kind(&self) -> MediaType {
        self.kind
    }

    /// Return a [`Span`] describing the macro target.
    ///
    /// This is the target exactly as written in the source, _before_ any
    /// attribute references within it are resolved. See
    /// [`resolved_target()`](Self::resolved_target) for the resolved form.
    pub fn target(&self) -> Option<&Span<'src>> {
        Some(&self.target)
    }

    /// Return the macro target after any attribute references within it have
    /// been resolved (honoring the [`attribute-missing`] document attribute).
    ///
    /// For the common case of a target with no attribute references, this is
    /// identical to the text of [`target()`](Self::target).
    ///
    /// [`attribute-missing`]: https://docs.asciidoctor.org/asciidoc/latest/attributes/unresolved-references/#missing
    pub fn resolved_target(&self) -> &str {
        self.resolved_target.as_ref()
    }

    /// Returns the value of the `imagesdir` document attribute in effect where
    /// this block appears, or `None` when it is unset there.
    ///
    /// `imagesdir` may be reassigned anywhere in a document, and Asciidoctor
    /// resolves each image (and a video's or audio's target) against the value
    /// in effect at the block. A renderer should therefore use this rather
    /// than the document's attribute at the end of parsing
    /// ([`Document::attribute_value`](crate::Document::attribute_value)). An
    /// `imagesdir` given in the block's own attribute list still takes
    /// precedence over it, as in Asciidoctor; that one is read from the
    /// attribute lists as usual.
    pub fn imagesdir(&self) -> Option<&str> {
        self.imagesdir.as_deref()
    }

    /// Resolve attribute references in this block's target, honoring the
    /// [`attribute-missing`] document attribute.
    ///
    /// On success the resolved target is stored (see
    /// [`resolved_target()`](Self::resolved_target)) and
    /// [`TargetResolution::Keep`] is returned. When the target references a
    /// missing attribute and `attribute-missing=drop-line` is in effect,
    /// [`TargetResolution::Drop`] is returned and the caller drops the
    /// entire block.
    ///
    /// When this block is an image that survives resolution, it is also
    /// recorded in the document catalog (a no-op unless
    /// [`catalog_assets`](Parser::with_catalog_assets) is enabled), mirroring
    /// the registration done for the inline `image:` macro.
    ///
    /// [`attribute-missing`]: https://docs.asciidoctor.org/asciidoc/latest/attributes/unresolved-references/#missing
    pub(crate) fn resolve_target(&mut self, parser: &Parser) -> TargetResolution {
        match substitute_attributes_in_macro_target(self.target, parser) {
            Some(resolved) => {
                self.resolved_target = resolved;
                self.imagesdir = parser
                    .attribute_value("imagesdir")
                    .as_str()
                    .map(str::to_owned);

                if self.kind == MediaType::Image {
                    self.alt = Some(self.resolve_alt(parser));

                    parser.register_image(self.resolved_target.to_string(), self.imagesdir.clone());
                }

                TargetResolution::Keep
            }
            None => TargetResolution::Drop,
        }
    }

    /// Return the image's alt text, as Asciidoctor's `Block#alt` reads it.
    ///
    /// The alt text is the first of these that is given:
    ///
    /// 1. the macro's `alt` attribute, named or else first positional;
    /// 2. an `alt` attribute named on an attribute line above the macro;
    /// 3. the first positional attribute of the lines above, without any
    ///    shorthand in it (`[Tiger#id]` gives `Tiger`);
    /// 4. one auto-generated from the base name of the [resolved
    ///    target](Self::resolved_target) (extension dropped, `-` and `_` turned
    ///    into spaces).
    ///
    /// An empty alt text counts as given, so `image::rule.png[alt=""]` has the
    /// alt text `""`, which marks a decorative image in HTML.
    ///
    /// The specialcharacters substitution is applied to it, and so is the
    /// replacements substitution, except to an auto-generated alt. So
    /// `image::tiger.png[A tiger's "roar" is < a bear's]` has the alt
    /// text `A tiger&#8217;s "roar" is &lt; a bear&#8217;s`. Double quotes are
    /// left as is: escaping them for an HTML attribute value is the
    /// converter's job.
    ///
    /// Returns `None` for a video or audio block, which has no alt text.
    pub fn alt(&self) -> Option<&str> {
        self.alt.as_deref()
    }

    /// Resolve this image's alt text (see [`alt()`](Self::alt)).
    fn resolve_alt(&self, parser: &Parser) -> String {
        let explicit_alt = self
            .macro_attrlist
            .named_or_positional_attribute("alt", 1)
            .map(|attr| attr.value())
            .or_else(|| {
                self.meta
                    .attrlist()
                    .and_then(|attrlist| attrlist.named_attribute("alt"))
                    .map(|attr| attr.value())
            })
            .or(self.alt.as_deref());

        if let Some(alt) = explicit_alt {
            let subs = SubstitutionGroup::Custom(vec![
                SubstitutionStep::SpecialCharacters,
                SubstitutionStep::CharacterReplacements,
            ]);
            return parser.apply_substitutions(alt, &subs);
        }

        let target = self.resolved_target();
        let base = target.rsplit('/').next().unwrap_or(target);
        let stem = base.rsplit_once('.').map_or(base, |(name, _)| name);
        let default_alt = stem.replace(['-', '_'], " ");

        let subs = SubstitutionGroup::Custom(vec![SubstitutionStep::SpecialCharacters]);
        parser.apply_substitutions(&default_alt, &subs)
    }

    /// Assign this block's caption (and number) from its context.
    ///
    /// Only an image is captionable, and it is captioned under the `figure`
    /// context (so its label comes from `figure-caption` and its number from
    /// the `figure-number` counter), mirroring Asciidoctor, which assigns
    /// the caption with the explicit key `figure`. A `caption` attribute on
    /// the macro itself wins over one on the block's attribute list; either
    /// supplies a verbatim, unnumbered override.
    ///
    /// This is called by the block parser **after** [`resolve_target`] keeps
    /// the block, so the auto-numbering counter is never consumed by an
    /// image that is subsequently dropped under
    /// `attribute-missing=drop-line`.
    ///
    /// [`resolve_target`]: Self::resolve_target
    pub(crate) fn assign_caption(&mut self, parser: &mut Parser) {
        if self.kind != MediaType::Image {
            return;
        }

        let explicit_caption = self
            .macro_attrlist
            .named_attribute("caption")
            .or_else(|| {
                self.meta
                    .attrlist()
                    .and_then(|attrlist| attrlist.named_attribute("caption"))
            })
            .map(|attr| attr.value().to_string());

        let caption = caption::assign_caption(
            parser,
            "figure",
            self.meta.title().is_some(),
            explicit_caption.as_deref(),
        );
        let number = caption.as_ref().and_then(|c| c.number);
        self.meta.set_caption(caption.map(|c| c.prefix), number);
    }

    /// Return the macro's attribute list.
    ///
    /// **IMPORTANT:** This is the list of attributes _within_ the macro block
    /// definition itself.
    ///
    /// When an image or video macro sets its `width` or `height` both by name
    /// and by position, the later entry is in effect, as in Asciidoctor. If
    /// that is the positional one, as in `video::a.mp4[width=1,200]`, its value
    /// is also recorded here as a named attribute, after the entries that were
    /// written. So [`named_or_positional_attribute`] returns the value in
    /// effect either way.
    ///
    /// See also [`attrlist()`] for attributes that can be defined before the
    /// macro invocation.
    ///
    /// [`named_or_positional_attribute`]: Attrlist::named_or_positional_attribute
    ///
    /// [`attrlist()`]: Self::attrlist()
    pub fn macro_attrlist(&self) -> &Attrlist<'src> {
        &self.macro_attrlist
    }
}

impl<'src> IsBlockSealed<'src> for MediaBlock<'src> {}

impl<'src> IsBlock<'src> for MediaBlock<'src> {
    fn content_model(&self) -> ContentModel {
        ContentModel::Empty
    }

    fn raw_context(&self) -> CowStr<'src> {
        match self.kind {
            MediaType::Audio => "audio",
            MediaType::Image => "image",
            MediaType::Video => "video",
        }
        .into()
    }

    fn resolved_context<'a>(&'a self) -> CowStr<'a>
    where
        'src: 'a,
    {
        // A style never replaces the context here: a block media macro keeps
        // its context whatever style it carries; Asciidoctor discards the style
        // of a media macro.
        self.raw_context()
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

    fn id<'a>(&'a self) -> Option<&'a str>
    where
        'src: 'a,
    {
        // In addition to a block anchor (`[[id]]`/`[#id]`) or the block
        // attribute list above the macro, a media block may carry its ID as a
        // named `id=` attribute _inside_ the macro attribute list (e.g.
        // `image::sunset.jpg[id=sunset-img]`), which the trait default does not
        // consider. That one wins, as in Asciidoctor, which merges the macro's
        // attributes into the block's last.
        self.macro_attrlist
            .id()
            .or_else(|| self.anchor().map(|a| a.data()))
            .or_else(|| self.attrlist().and_then(|attrlist| attrlist.id()))
    }

    fn roles<'a>(&'a self) -> Vec<&'a str>
    where
        'src: 'a,
    {
        macro_attrlist::merged_roles(self.attrlist(), &self.macro_attrlist)
    }

    fn options<'a>(&'a self) -> Vec<&'a str>
    where
        'src: 'a,
    {
        macro_attrlist::merged_options(self.attrlist(), &self.macro_attrlist)
    }

    fn has_option(&self, name: &str) -> bool {
        macro_attrlist::merged_has_option(self.attrlist(), &self.macro_attrlist, name)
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
}

impl<'src> HasSpan<'src> for MediaBlock<'src> {
    fn span(&self) -> Span<'src> {
        self.source
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use std::ops::Deref;

    use crate::{
        blocks::{ContentModel, MediaType, metadata::BlockMetadata},
        tests::prelude::*,
    };

    #[test]
    fn impl_clone() {
        // Silly test to mark the #[derive(...)] line as covered.
        let mut parser = Parser::default();

        let b1 =
            crate::blocks::MediaBlock::parse(&BlockMetadata::new("image::foo.jpg[]"), &mut parser)
                .unwrap_if_no_warnings()
                .unwrap()
                .item;

        let b2 = b1.clone();
        assert_eq!(b1, b2);
    }

    #[test]
    fn err_empty_source() {
        let mut parser = Parser::default();
        assert!(
            crate::blocks::MediaBlock::parse(&BlockMetadata::new(""), &mut parser)
                .unwrap_if_no_warnings()
                .is_none()
        );
    }

    #[test]
    fn err_only_spaces() {
        let mut parser = Parser::default();
        assert!(
            crate::blocks::MediaBlock::parse(&BlockMetadata::new("    "), &mut parser)
                .unwrap_if_no_warnings()
                .is_none()
        );
    }

    #[test]
    fn err_macro_name_not_word_char() {
        // A macro name must begin with a word character; a leading `#` is
        // rejected before any name is captured (see `take_block_macro_name`).
        let mut parser = Parser::default();
        let maw = crate::blocks::MediaBlock::parse(
            &BlockMetadata::new("#xyz::bar[blah,blap]"),
            &mut parser,
        );

        assert!(maw.item.is_none());
        assert!(maw.warnings.is_empty());
    }

    #[test]
    fn err_missing_double_colon() {
        let mut parser = Parser::default();
        let maw = crate::blocks::MediaBlock::parse(
            &BlockMetadata::new("image:bar[blah,blap]"),
            &mut parser,
        );

        assert!(maw.item.is_none());

        assert_eq!(
            maw.warnings,
            vec![Warning {
                location: Span {
                    data: ":bar[blah,blap]",
                    line: 1,
                    col: 6,
                    offset: 5,
                },
                kind: WarningKind::MacroMissingSeparator,
            }]
        );
    }

    #[test]
    fn err_missing_macro_attrlist() {
        let mut parser = Parser::default();
        let maw = crate::blocks::MediaBlock::parse(
            &BlockMetadata::new("image::barblah,blap]"),
            &mut parser,
        );

        assert!(maw.item.is_none());

        assert_eq!(
            maw.warnings,
            vec![Warning {
                location: Span {
                    data: "",
                    line: 1,
                    col: 21,
                    offset: 20,
                },
                kind: WarningKind::MacroMissingAttributeList,
            }]
        );
    }

    #[test]
    fn err_unknown_type() {
        let mut parser = Parser::default();
        assert!(
            crate::blocks::MediaBlock::parse(&BlockMetadata::new("imagex::bar[]"), &mut parser)
                .unwrap_if_no_warnings()
                .is_none()
        );
    }

    #[test]
    fn err_no_attr_list() {
        let mut parser = Parser::default();
        assert!(
            crate::blocks::MediaBlock::parse(&BlockMetadata::new("image::bar"), &mut parser)
                .unwrap_if_no_warnings()
                .is_none()
        );
    }

    #[test]
    fn err_attr_list_not_closed() {
        let mut parser = Parser::default();
        assert!(
            crate::blocks::MediaBlock::parse(&BlockMetadata::new("image::bar[blah"), &mut parser)
                .unwrap_if_no_warnings()
                .is_none()
        );
    }

    #[test]
    fn err_unexpected_after_attr_list() {
        let mut parser = Parser::default();
        assert!(
            crate::blocks::MediaBlock::parse(
                &BlockMetadata::new("image::bar[blah]bonus"),
                &mut parser
            )
            .unwrap_if_no_warnings()
            .is_none()
        );
    }

    #[test]
    fn simplest_block_macro() {
        let mut parser = Parser::default();

        let mi = crate::blocks::MediaBlock::parse(&BlockMetadata::new("image::[]"), &mut parser);
        assert!(mi.item.is_none());

        assert_eq!(
            mi.warnings,
            vec![Warning {
                location: Span {
                    data: "[]",
                    line: 1,
                    col: 8,
                    offset: 7,
                },
                kind: WarningKind::MediaMacroMissingTarget,
            }]
        );
    }

    #[test]
    fn has_target() {
        let mut parser = Parser::default();

        let mi = crate::blocks::MediaBlock::parse(&BlockMetadata::new("image::bar[]"), &mut parser)
            .unwrap_if_no_warnings()
            .unwrap();

        assert_eq!(
            mi.item,
            MediaBlock {
                kind: MediaType::Image,
                target: Span {
                    data: "bar",
                    line: 1,
                    col: 8,
                    offset: 7,
                },
                macro_attrlist: Attrlist {
                    attributes: &[],
                    anchor: None,
                    source: Span {
                        data: "",
                        line: 1,
                        col: 12,
                        offset: 11,
                    }
                },
                source: Span {
                    data: "image::bar[]",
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
            }
        );

        assert_eq!(
            mi.after,
            Span {
                data: "",
                line: 1,
                col: 13,
                offset: 12
            }
        );

        assert_eq!(mi.item.content_model(), ContentModel::Empty);
        assert_eq!(mi.item.raw_context().deref(), "image");
        assert!(mi.item.child_blocks().next().is_none());
        assert!(mi.item.title_source().is_none());
        assert!(mi.item.title().is_none());
        assert!(mi.item.anchor().is_none());
        assert!(mi.item.anchor_reftext().is_none());
        assert!(mi.item.attrlist().is_none());
        assert_eq!(mi.item.substitution_group(), SubstitutionGroup::Normal);
    }

    #[test]
    fn has_target_and_attrlist() {
        let mut parser = Parser::default();

        let mi =
            crate::blocks::MediaBlock::parse(&BlockMetadata::new("image::bar[blah]"), &mut parser)
                .unwrap_if_no_warnings()
                .unwrap();

        assert_eq!(
            mi.item,
            MediaBlock {
                kind: MediaType::Image,
                target: Span {
                    data: "bar",
                    line: 1,
                    col: 8,
                    offset: 7,
                },
                macro_attrlist: Attrlist {
                    attributes: &[ElementAttribute {
                        name: None,
                        shorthand_items: &[],
                        value: "blah"
                    }],
                    anchor: None,
                    source: Span {
                        data: "blah",
                        line: 1,
                        col: 12,
                        offset: 11,
                    }
                },
                source: Span {
                    data: "image::bar[blah]",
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
            }
        );

        assert_eq!(
            mi.after,
            Span {
                data: "",
                line: 1,
                col: 17,
                offset: 16
            }
        );
    }

    #[test]
    fn audio() {
        let mut parser = Parser::default();

        let mi = crate::blocks::MediaBlock::parse(&BlockMetadata::new("audio::bar[]"), &mut parser)
            .unwrap_if_no_warnings()
            .unwrap();

        assert_eq!(
            mi.item,
            MediaBlock {
                kind: MediaType::Audio,
                target: Span {
                    data: "bar",
                    line: 1,
                    col: 8,
                    offset: 7,
                },
                macro_attrlist: Attrlist {
                    attributes: &[],
                    anchor: None,
                    source: Span {
                        data: "",
                        line: 1,
                        col: 12,
                        offset: 11,
                    }
                },
                source: Span {
                    data: "audio::bar[]",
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
            }
        );

        assert_eq!(
            mi.after,
            Span {
                data: "",
                line: 1,
                col: 13,
                offset: 12
            }
        );

        assert_eq!(mi.item.content_model(), ContentModel::Empty);
        assert_eq!(mi.item.raw_context().deref(), "audio");
        assert!(mi.item.child_blocks().next().is_none());
        assert!(mi.item.title_source().is_none());
        assert!(mi.item.title().is_none());
        assert!(mi.item.anchor().is_none());
        assert!(mi.item.anchor_reftext().is_none());
        assert!(mi.item.attrlist().is_none());
        assert_eq!(mi.item.substitution_group(), SubstitutionGroup::Normal);
    }

    #[test]
    fn video() {
        let mut parser = Parser::default();

        let mi = crate::blocks::MediaBlock::parse(&BlockMetadata::new("video::bar[]"), &mut parser)
            .unwrap_if_no_warnings()
            .unwrap();

        assert_eq!(
            mi.item,
            MediaBlock {
                kind: MediaType::Video,
                target: Span {
                    data: "bar",
                    line: 1,
                    col: 8,
                    offset: 7,
                },
                macro_attrlist: Attrlist {
                    attributes: &[],
                    anchor: None,
                    source: Span {
                        data: "",
                        line: 1,
                        col: 12,
                        offset: 11,
                    }
                },
                source: Span {
                    data: "video::bar[]",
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
            }
        );

        assert_eq!(
            mi.after,
            Span {
                data: "",
                line: 1,
                col: 13,
                offset: 12
            }
        );

        assert_eq!(mi.item.content_model(), ContentModel::Empty);
        assert_eq!(mi.item.raw_context().deref(), "video");
        assert!(mi.item.child_blocks().next().is_none());
        assert!(mi.item.title_source().is_none());
        assert!(mi.item.title().is_none());
        assert!(mi.item.anchor().is_none());
        assert!(mi.item.anchor_reftext().is_none());
        assert!(mi.item.attrlist().is_none());
        assert_eq!(mi.item.substitution_group(), SubstitutionGroup::Normal);
    }

    #[test]
    fn err_duplicate_comma() {
        let mut parser = Parser::default();
        let maw = crate::blocks::MediaBlock::parse(
            &BlockMetadata::new("image::bar[blah,,blap]"),
            &mut parser,
        );

        let mi = maw.item.unwrap().clone();

        assert_eq!(
            mi.item,
            MediaBlock {
                kind: MediaType::Image,
                target: Span {
                    data: "bar",
                    line: 1,
                    col: 8,
                    offset: 7,
                },
                macro_attrlist: Attrlist {
                    attributes: &[
                        ElementAttribute {
                            name: None,
                            shorthand_items: &[],
                            value: "blah"
                        },
                        ElementAttribute {
                            name: None,
                            shorthand_items: &[],
                            value: "blap"
                        }
                    ],
                    anchor: None,
                    source: Span {
                        data: "blah,,blap",
                        line: 1,
                        col: 12,
                        offset: 11,
                    }
                },
                source: Span {
                    data: "image::bar[blah,,blap]",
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
            }
        );

        assert_eq!(
            mi.after,
            Span {
                data: "",
                line: 1,
                col: 23,
                offset: 22
            }
        );

        assert_eq!(
            maw.warnings,
            vec![Warning {
                location: Span {
                    data: "blah,,blap",
                    line: 1,
                    col: 12,
                    offset: 11,
                },
                kind: WarningKind::EmptyAttributeValue,
            }]
        );
    }

    mod target_resolution {
        #![allow(clippy::indexing_slicing)]

        use crate::{
            blocks::{MediaBlock, media::TargetResolution, metadata::BlockMetadata},
            parser::ModificationContext,
            tests::prelude::*,
            warnings::WarningKind,
        };

        /// Parses `input` as a media block and resolves its target against
        /// `parser`, returning the resolved [`MediaBlock`] (or `None` if the
        /// block was dropped).
        fn resolve<'i>(input: &'i str, parser: &mut Parser) -> Option<MediaBlock<'i>> {
            let mut block = MediaBlock::parse(&BlockMetadata::new(input), parser)
                .unwrap_if_no_warnings()
                .unwrap()
                .item;

            match block.resolve_target(parser) {
                TargetResolution::Keep => Some(block),
                TargetResolution::Drop => None,
            }
        }

        fn parser_with_mode(mode: &str) -> Parser {
            Parser::default().with_intrinsic_attribute(
                "attribute-missing",
                mode,
                ModificationContext::Anywhere,
            )
        }

        #[test]
        fn target_without_reference_is_unchanged() {
            // The fast path (no `{`) returns the borrowed target verbatim.
            let mut p = Parser::default();
            let block = resolve("image::foo.png[]", &mut p).unwrap();
            assert_eq!(block.resolved_target(), "foo.png");
        }

        #[test]
        fn resolves_a_defined_reference() {
            let mut p = Parser::default().with_intrinsic_attribute(
                "name",
                "bar",
                ModificationContext::Anywhere,
            );
            let block = resolve("image::pre-{name}-post.png[]", &mut p).unwrap();
            assert_eq!(block.resolved_target(), "pre-bar-post.png");
        }

        #[test]
        fn skip_leaves_a_missing_reference_in_place() {
            // `skip` is the default `attribute-missing` mode.
            let mut p = Parser::default();
            let block = resolve("image::a{missing}b.png[]", &mut p).unwrap();
            assert_eq!(block.resolved_target(), "a{missing}b.png");
            assert!(p.take_substitution_warnings().is_empty());
        }

        #[test]
        fn drop_removes_only_the_missing_reference() {
            let mut p = parser_with_mode("drop");
            let block = resolve("image::a{missing}b.png[]", &mut p).unwrap();
            assert_eq!(block.resolved_target(), "ab.png");
        }

        #[test]
        fn warn_leaves_the_reference_and_records_a_warning() {
            let mut p = parser_with_mode("warn");
            let block = resolve("image::a{missing}b.png[]", &mut p).unwrap();
            assert_eq!(block.resolved_target(), "a{missing}b.png");

            let warnings = p.take_substitution_warnings();
            assert_eq!(warnings.len(), 1);
            assert_eq!(
                warnings[0].warning,
                WarningKind::SkippingReferenceToMissingAttribute {
                    name: "missing".to_string()
                }
            );
        }

        #[test]
        fn warn_points_at_the_precise_reference_in_the_target() {
            // A macro target is substituted over its *own* source text, so a
            // match's offsets are source offsets and the warning names the
            // exact reference rather than the whole target (issue #564; see
            // `AttributeReplacer::over_its_own_source`).
            let source = "image::a{missing}b.png[]";
            let mut p = parser_with_mode("warn");
            resolve(source, &mut p).unwrap();

            let warnings = p.take_substitution_warnings();
            assert_eq!(warnings.len(), 1);

            let located = source
                .get(warnings[0].offset..warnings[0].offset + warnings[0].len)
                .unwrap();

            assert_eq!(located, "{missing}");
        }

        #[test]
        fn drop_line_drops_the_whole_block() {
            let mut p = parser_with_mode("drop-line");
            assert!(resolve("image::a{missing}b.png[]", &mut p).is_none());

            // Dropping the block is surfaced as a diagnostic naming the missing
            // attribute (the crate's analogue of Asciidoctor's INFO log).
            let warnings = p.take_substitution_warnings();
            assert_eq!(warnings.len(), 1);
            assert_eq!(
                warnings[0].warning,
                WarningKind::SkippingReferenceToMissingAttribute {
                    name: "missing".to_string()
                }
            );
        }

        #[test]
        fn drop_line_keeps_a_block_whose_reference_resolves() {
            let mut p = parser_with_mode("drop-line").with_intrinsic_attribute(
                "name",
                "bar",
                ModificationContext::Anywhere,
            );
            let block = resolve("image::{name}.png[]", &mut p).unwrap();
            assert_eq!(block.resolved_target(), "bar.png");
        }

        #[test]
        fn drop_line_drops_a_top_level_block_but_keeps_following_blocks() {
            // Exercises the drop at the document (non-list) level, which flows
            // through `parse_blocks_until`.
            let doc = Parser::default().parse(
                ":attribute-missing: drop-line\n\nimage::{unresolved}[]\n\nparagraph after\n",
            );

            assert_css(&doc, ".imageblock", 0);
            assert_css(&doc, ".paragraph", 1);
        }

        #[test]
        fn drop_line_drops_a_top_level_audio_block() {
            // Audio is a block macro too, so it honors `drop-line` just like an
            // image block.
            let doc = Parser::default().parse(
                ":attribute-missing: drop-line\n\naudio::{unresolved}[]\n\nparagraph after\n",
            );

            assert_css(&doc, ".audioblock", 0);
            assert_css(&doc, ".paragraph", 1);
        }

        #[test]
        fn escaped_missing_reference_never_drops_the_block() {
            // An escaped reference is not a missing reference, so even under
            // `drop-line` the block survives. As elsewhere in the crate, the
            // escaping backslash is removed and the reference is passed through
            // literally.
            let mut p = parser_with_mode("drop-line");
            let block = resolve("image::a\\{missing}b.png[]", &mut p).unwrap();
            assert_eq!(block.resolved_target(), "a{missing}b.png");
            assert!(p.take_substitution_warnings().is_empty());
        }
    }

    mod alt {
        #![allow(clippy::panic)]

        use crate::{
            Parser,
            blocks::{Block, FindBlocks},
        };

        /// Parses `input` and returns the alt text of its first (media) block.
        fn alt_of(input: &str) -> Option<String> {
            let doc = Parser::default().parse(input);
            match doc
                .child_blocks()
                .find(|block| !matches!(block, Block::DocumentAttribute(_)))
            {
                Some(Block::Media(media)) => media.alt().map(str::to_owned),
                other => panic!("expected a media block, got {other:?}"),
            }
        }

        #[test]
        fn applies_special_characters_and_replacements() {
            assert_eq!(
                alt_of("image::tiger-roar.png[A tiger's \"roar\" is < a bear's \"growl\"]")
                    .as_deref(),
                Some("A tiger&#8217;s \"roar\" is &lt; a bear&#8217;s \"growl\"")
            );
        }

        #[test]
        fn named_alt() {
            assert_eq!(
                alt_of("image::tiger.png[alt=Fish & Chips (C)]").as_deref(),
                Some("Fish &amp; Chips &#169;")
            );
        }

        #[test]
        fn alt_from_block_attrlist() {
            assert_eq!(
                alt_of("[It's a tiger]\nimage::tiger.png[]").as_deref(),
                Some("It&#8217;s a tiger")
            );
        }

        #[test]
        fn macro_alt_wins_over_block_attrlist() {
            assert_eq!(
                alt_of("[Block alt]\nimage::tiger.png[Macro alt]").as_deref(),
                Some("Macro alt")
            );
        }

        /// Checks the alt text of an image with each list of attribute lines
        /// above it, and each attribute list in the macro. Every expected value
        /// is what Asciidoctor 2.0.26 gives.
        #[track_caller]
        fn check(cases: &[(&str, &str, &str)]) {
            for (above, in_macro, expected) in cases {
                let source = format!("{above}\nimage::a-b.png[{in_macro}]");
                assert_eq!(alt_of(&source).as_deref(), Some(*expected), "{source}");
            }
        }

        #[test]
        fn blank_macro_alt_falls_back_to_attribute_lines() {
            check(&[
                ("[Above]", ",200", "Above"),
                ("[Above]", "alt=None", "Above"),
                ("[Above]", "{empty}", "Above"),
                ("[alt=X]", ",200", "X"),
            ]);
        }

        #[test]
        fn empty_alt_is_an_alt() {
            check(&[
                ("[Above]", "alt=\"\"", ""),
                ("[Above]", "alt=", ""),
                ("[Above]", "\"\"", ""),
                ("[alt=X]", "alt=\"\"", ""),
                ("[alt=\"\"]", "", ""),
                ("[Above,alt=]", "", ""),
                ("[\"\"]", "", ""),
            ]);

            assert_eq!(alt_of("image::a.png[alt=\"\"]").as_deref(), Some(""));
        }

        #[test]
        fn named_alt_in_attribute_lines() {
            check(&[
                ("[alt=X]", "", "X"),
                ("[alt=a & (C)]", "", "a &amp; &#169;"),
                ("[alt=X]", "Macro", "Macro"),
                ("[alt=X]", "alt=Macro", "Macro"),
                // Above the macro, a name wins over a position in any order.
                ("[Above,alt=X]", "", "X"),
                ("[alt=X,Above]", "", "X"),
                ("[alt=X]\n[Above]", "", "X"),
                ("[Above]\n[alt=X]", "", "X"),
                ("[alt=X]\n[alt=Y]", "", "Y"),
                ("[alt=X]\n[alt=None]", "", "X"),
                // In the macro, they are both `alt`, so the later one wins.
                ("[Above]", "Macro,alt=X", "X"),
            ]);
        }

        #[test]
        fn positional_alt_and_shorthand_in_attribute_lines() {
            check(&[
                ("[#x]\n[Above]", "", "Above"),
                ("[Above]\n[#x]", "", "Above"),
                ("[Above#x.r%o]", "", "Above"),
                ("[.r]\n[Above.s]\n[%o]", "", "Above"),
                ("[#x]", "", "a b"),
                ("[.r]", ",200", "a b"),
                // A text with a space in it holds no shorthand.
                ("[Two words]\n[#x]", "", "Two words"),
                ("[#x]\n[Two words]", "", "Two words"),
                ("[Two words#x]", "", "Two words#x"),
                ("[\"Quoted, text\"]\n[.r]", "", "Quoted, text"),
                (":t: Text\n\n[{t}#x]\n[.r]", "", "Text"),
            ]);
        }

        #[test]
        fn last_positional_alt_in_attribute_lines_wins() {
            check(&[
                ("[One]\n[Two]", "", "Two"),
                ("[One]\n[role=r]", "", "One"),
                // A blank first entry clears the one above. A line with no
                // entries does not.
                ("[One]\n[,200]", "", "a b"),
                ("[One]\n[,]", "", "a b"),
                ("[One]\n[]", "", "One"),
                ("[One]\n[{empty}]", "", "One"),
                // An entry with the value `None` is ignored but still counts
                // as an entry.
                ("[One]\n[,width=None]", "", "a b"),
                ("[One]\n[{empty},alt=None]", "", "a b"),
                ("[One]\n[width=None]", "", "One"),
            ]);
        }

        #[test]
        fn default_alt_gets_special_characters_only() {
            // An alt auto-generated from the target's base name gets the
            // specialcharacters substitution but not the replacements one,
            // mirroring Asciidoctor's `default-alt` handling.
            assert_eq!(
                alt_of("image::images/tom's_cats-&-dogs.png[]").as_deref(),
                Some("tom's cats &amp; dogs")
            );
        }

        #[test]
        fn default_alt_without_extension() {
            assert_eq!(alt_of("image::tiger[]").as_deref(), Some("tiger"));
        }

        #[test]
        fn video_has_no_alt() {
            assert_eq!(alt_of("video::movie.mp4[A movie]"), None);
        }
    }

    /// The macro's own attribute list and the one above the block act as one
    /// set of attributes (issue #1766). Every expected value here is what
    /// Asciidoctor 2.0.26 gives for the same source.
    /// Every expected value is what Asciidoctor 2.0.26 gives.
    mod dimensions {
        #![allow(clippy::panic)]

        use crate::{
            Parser,
            attributes::Attrlist,
            blocks::{Block, FindBlocks},
        };

        /// Parses `input` and passes the macro's attribute list to `check`.
        fn with_macro_attrlist(input: &str, check: impl FnOnce(&Attrlist<'_>)) {
            let doc = Parser::default().parse(input);
            match doc.child_blocks().next() {
                Some(Block::Media(media)) => check(media.macro_attrlist()),
                other => panic!("expected a media block, got {other:?}"),
            }
        }

        #[test]
        fn later_of_named_and_positional_wins() {
            for (list, width, height) in [
                ("width=1,200", Some("200"), None),
                ("A,200,width=1", Some("1"), None),
                ("height=1,,300", None, Some("300")),
                ("A,200,300,height=1", Some("200"), Some("1")),
                ("width=1,200,height=2", Some("200"), Some("2")),
                ("height=2,width=1,300", Some("1"), Some("300")),
                ("height=2,200,300", Some("200"), Some("300")),
                ("width=1,200,width=3", Some("3"), None),
                ("width=1,200,width=None", Some("200"), None),
                ("width=1,None", Some("None"), None),
                ("width=1,\"\"", Some(""), None),
                ("width=1,", Some("1"), None),
                ("width=1,'2,3'", Some("2,3"), None),
                ("width=\"None\",200", Some("200"), None),
            ] {
                for target in ["image::a.png", "video::a.mp4"] {
                    let input = format!("{target}[{list}]");

                    with_macro_attrlist(&input, |attrlist| {
                        let value = |name, position| {
                            attrlist
                                .named_or_positional_attribute(name, position)
                                .map(|attr| attr.value())
                        };

                        assert_eq!(value("width", 2), width, "{input}");
                        assert_eq!(value("height", 3), height, "{input}");
                    });
                }
            }
        }

        #[test]
        fn resolved_value_follows_the_entries_written() {
            let entries = |input: &str| {
                let mut entries = vec![];

                with_macro_attrlist(input, |attrlist| {
                    entries.extend(
                        attrlist
                            .attributes()
                            .map(|attr| (attr.name().map(str::to_owned), attr.value().to_owned())),
                    );
                });

                entries
            };

            let named = |name: &str, value: &str| (Some(name.to_owned()), value.to_owned());
            let positional = |value: &str| (None, value.to_owned());

            assert_eq!(
                entries("image::a.png[width=1,200]"),
                [
                    named("width", "1"),
                    positional("200"),
                    named("width", "200")
                ]
            );

            // Nothing is added when the named entry is the later one, or the
            // only one, or when there is none.
            assert_eq!(
                entries("image::a.png[A,200,width=1]"),
                [positional("A"), positional("200"), named("width", "1")]
            );
            assert_eq!(
                entries("image::a.png[A,200]"),
                [positional("A"), positional("200")]
            );

            // An audio macro has no positional attributes.
            assert_eq!(
                entries("audio::a.mp3[width=1,200]"),
                [named("width", "1"), positional("200")]
            );
        }
    }

    mod merged_attrlists {
        use pretty_assertions_sorted::assert_eq;

        use crate::{
            blocks::{Block, FindBlocks, IsBlock},
            tests::prelude::*,
        };

        #[track_caller]
        fn check(source: &str, roles: &[&str], options: &[&str]) {
            let doc = Parser::default().parse(source);
            let block = doc
                .child_blocks()
                .find(|block| matches!(block, Block::Media(_)))
                .unwrap();

            let Block::Media(media) = block else {
                unreachable!()
            };

            // `Block` must agree with the media block it wraps.
            assert_eq!(block.roles(), roles);
            assert_eq!(media.roles(), roles);
            assert_eq!(block.options(), options);
            assert_eq!(media.options(), options);

            for name in [
                "autoplay",
                "interactive",
                "loop",
                "muted",
                "nocontrols",
                "zed",
                "",
            ] {
                assert_eq!(block.has_option(name), options.contains(&name), "{name}");
                assert_eq!(media.has_option(name), options.contains(&name), "{name}");
            }
        }

        #[test]
        fn image_macro_attrlist() {
            let source = "image::a.png[role=\"r1 r2\",id=mid,title=T,opts=interactive]";
            check(source, &["r1", "r2"], &["interactive"]);

            let doc = Parser::default().parse(source);
            let block = doc.child_blocks().next().unwrap();
            assert_eq!(block.id(), Some("mid"));
            assert_eq!(block.title(), Some("T"));
        }

        #[test]
        fn video_and_audio_macro_attrlist() {
            check("video::a.mp4[role=r]", &["r"], &[]);
            check("audio::a.mp3[role=r,opts=loop]", &["r"], &["loop"]);
        }

        #[test]
        fn neither_attrlist() {
            check("image::a.png[]", &[], &[]);
        }

        #[test]
        fn block_attrlist_only() {
            check("[role=q]\nimage::b.png[]", &["q"], &[]);
            check("[.q%autoplay]\nvideo::b.mp4[]", &["q"], &["autoplay"]);
        }

        #[test]
        fn macro_role_replaces_every_role_above() {
            check("[.q]\nvideo::a.mp4[role=r]", &["r"], &[]);
            check("[.a,role=b]\nimage::b.png[role=c]", &["c"], &[]);
        }

        #[test]
        fn empty_macro_role_clears_the_roles_above() {
            check("[.q]\nimage::b.png[role=]", &[], &[]);
            check("[.q]\nimage::b.png[role=\"\"]", &[], &[]);
            check("[.q]\nimage::b.png[role=\"  \"]", &[], &[]);
        }

        #[test]
        fn none_macro_value_leaves_the_attrlist_above() {
            // An attribute whose value is `None` is skipped, not set.
            check("[.q]\nimage::b.png[role=None]", &["q"], &[]);
            check("[%autoplay]\nvideo::b.mp4[opts=None]", &[], &["autoplay"]);
        }

        #[test]
        fn options_of_both_attrlists_apply() {
            check(
                "[%autoplay]\nvideo::b.mp4[opts=loop]",
                &[],
                &["autoplay", "loop"],
            );
            check(
                "[%autoplay]\nvideo::b.mp4[options=\"loop, nocontrols\"]",
                &[],
                &["autoplay", "loop", "nocontrols"],
            );
        }

        #[test]
        fn option_in_both_attrlists_is_reported_once() {
            check("[%loop]\nvideo::b.mp4[opts=loop]", &[], &["loop"]);
            check(
                "[%autoplay]\nvideo::b.mp4[opts=\"loop,autoplay,muted\"]",
                &[],
                &["autoplay", "loop", "muted"],
            );
        }

        #[test]
        fn empty_macro_options_keep_the_options_above() {
            check("[%autoplay]\nvideo::b.mp4[opts=]", &[], &["autoplay"]);
            check("[%autoplay]\nvideo::b.mp4[opts=\"\"]", &[], &["autoplay"]);
        }

        #[test]
        fn no_shorthand_in_the_macro() {
            // The macro's first positional attribute is the alt text or the
            // poster, so it is not read as shorthand.
            check("video::a.mp4[.r%loop]", &[], &[]);
            check(
                "[.q%autoplay]\nvideo::a.mp4[.r%loop]",
                &["q"],
                &["autoplay"],
            );
        }

        #[test]
        fn attribute_references_in_the_macro() {
            check(
                ":r: zed\n\n[.q]\nimage::a.png[role={r},opts={r}]",
                &["zed"],
                &["zed"],
            );
        }

        #[test]
        fn selector_matches_the_macro_role() {
            use crate::blocks::BlockSelector;

            let doc = Parser::default().parse("[.q]\nimage::a.png[role=r]");
            let count =
                |role: &'static str| doc.find_blocks(&BlockSelector::new().role(role)).count();

            assert_eq!(count("r"), 1);
            assert_eq!(count("q"), 0);
        }
    }

    mod media_type {
        mod impl_debug {
            use crate::blocks::MediaType;

            #[test]
            fn image() {
                let media_type = MediaType::Image;
                let debug_output = format!("{:?}", media_type);
                assert_eq!(debug_output, "MediaType::Image");
            }

            #[test]
            fn video() {
                let media_type = MediaType::Video;
                let debug_output = format!("{:?}", media_type);
                assert_eq!(debug_output, "MediaType::Video");
            }

            #[test]
            fn audio() {
                let media_type = MediaType::Audio;
                let debug_output = format!("{:?}", media_type);
                assert_eq!(debug_output, "MediaType::Audio");
            }
        }
    }
}
