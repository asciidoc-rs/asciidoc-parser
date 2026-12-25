use std::{fmt::Debug, sync::LazyLock};

use regex::Regex;

use crate::{
    attributes::Attrlist,
    inlines::{
        Anchor, Callout, CalloutGuard, Footnote, Image, IndexTerm, Ref, Stem, StemNotation,
        StyleVariant, Styled, Ui, UiKind,
    },
    parser::{
        DerivedReference, ImageContext, RenderContext, ResolvedReference, SafeMode, SvgContext,
        XrefSignifier, XrefStyle,
    },
    strings::CowStr,
};

/// An implementation of `InlineRenderer` converts the inline content of a
/// block into the format which will ultimately be presented in the final
/// converted output.
///
/// An implementation is provided for HTML output ([`HtmlInlineRenderer`]);
/// alternative implementations (not provided in this crate) could support
/// other output formats.
///
/// The trait is the crate's **inline** seam and nothing more: every method
/// renders (or resolves a URI for) one inline construct. Assembling those
/// renderings into blocks and into a document is the caller's job — see
/// [`Content::render_with`](crate::content::Content::render_with), which folds
/// one content's inline tree through an implementation of this trait.
///
/// ## Overriding only what differs
///
/// Every method has a default body, so an implementation only needs to override
/// the substitutions whose output it wants to change and inherits the built-in
/// HTML output for the rest. In particular, [`image_uri`](Self::image_uri) and
/// [`render_image`](Self::render_image) inherit the crate's `data-uri`
/// embedding and `opts=inline` SVG handling — which read bytes through the
/// [`ImageFileHandler`](crate::parser::ImageFileHandler) and
/// [`SvgFileHandler`](crate::parser::SvgFileHandler) the parse was configured
/// with — so a downstream renderer gets that behavior without needing to
/// reproduce it.
///
/// Note that these defaults delegate to the HTML renderer's *own* methods
/// rather than routing back through `self`: an override of one method does not
/// change what a still-defaulted sibling emits. For example, overriding
/// [`image_uri`](Self::image_uri) alone does not change the URI that the
/// inherited [`render_image`](Self::render_image) or
/// [`render_icon`](Self::render_icon) produces — override that method too
/// (calling `self.image_uri(…)`) if the two must agree. The sole exception is
/// [`icon_uri`](Self::icon_uri): its default derives an icon path and then
/// calls `self.image_uri(…)`, so it alone *does* reflect an `image_uri`
/// override. A renderer that resolves asset URIs itself can reach the same
/// handlers — and the same [`PathResolver`](crate::parser::PathResolver) — off
/// the [`RenderContext`] it is handed, through
/// [`image_file_handler`](RenderContext::image_file_handler),
/// [`svg_file_handler`](RenderContext::svg_file_handler), and
/// [`path_resolver`](RenderContext::path_resolver). The identically-named
/// [`Parser`](crate::Parser) accessors answer the same question for a caller
/// that holds the parser, which a renderer does not.
///
/// ## Method signatures
///
/// Every `render_*` method takes its arguments in the same order:
///
/// 1. what is being rendered — the inline node itself ([`Styled`], [`Image`],
///    [`Ui`], [`Ref`], …), or, for a construct that has no node of its own or
///    is rendered after its tree is gone, a value or `non_exhaustive` parameter
///    struct ([`SpecialCharacter`], [`XrefRenderParams`]);
/// 2. any of the node's children *already rendered* — a span's `body`, a link's
///    `link_text` — which is a per-render result and so cannot live on the
///    node;
/// 3. the [`RenderContext`] — the document state where the element was written,
///    passed to every method whether or not the built-in renderer reads it;
/// 4. `dest`, the buffer to write to.
///
/// The URI helpers ([`image_uri`](Self::image_uri),
/// [`icon_uri`](Self::icon_uri)) follow the same order, minus `dest`. Because a
/// node is `non_exhaustive` and every method already has the context, the
/// parser can hand a renderer more information later without changing any of
/// these signatures.
///
/// # Thread safety
///
/// Implementations must be [`Send`] and [`Sync`]. Clones of a
/// [`Parser`](crate::Parser) share one renderer, and a multi-document pipeline
/// may run those clones on several threads at once, so the renderer can be
/// called concurrently. Keep any mutable state behind a
/// [`Mutex`](std::sync::Mutex) or atomics. See the "Threads" section of
/// [`Parser`](crate::Parser#threads).
///
/// # Example
///
/// A renderer that writes formatted spans as Markdown and leaves `<`, `>`, and
/// `&` unescaped, inheriting the built-in HTML output for everything else:
///
/// ```
/// use asciidoc_parser::{
///     Parser,
///     blocks::{Block, FindBlocks, IsBlock},
///     inlines::{StyleVariant, Styled},
///     parser::{HtmlInlineRenderer, InlineRenderer, RenderContext, SpecialCharacter},
/// };
///
/// #[derive(Debug)]
/// struct MarkdownRenderer;
///
/// impl InlineRenderer for MarkdownRenderer {
///     fn render_styled(
///         &self,
///         styled: &Styled<'_>,
///         body: &str,
///         context: &RenderContext,
///         dest: &mut String,
///     ) {
///         let delimiter = match styled.variant {
///             StyleVariant::Strong => "**",
///             StyleVariant::Emphasis => "_",
///             StyleVariant::Code => "`",
///             // Fall back to the built-in HTML for anything else.
///             _ => {
///                 return HtmlInlineRenderer::default()
///                     .render_styled(styled, body, context, dest);
///             }
///         };
///         dest.push_str(delimiter);
///         dest.push_str(body);
///         dest.push_str(delimiter);
///     }
///
///     fn render_special_character(
///         &self,
///         type_: SpecialCharacter,
///         _context: &RenderContext,
///         dest: &mut String,
///     ) {
///         dest.push(match type_ {
///             SpecialCharacter::Lt => '<',
///             SpecialCharacter::Gt => '>',
///             SpecialCharacter::Ampersand => '&',
///         });
///     }
/// }
///
/// let source = "Use *bold*, _italic_ & `code` <here>.\n";
/// let doc = Parser::default().parse(source);
/// let Some(Block::Simple(paragraph)) = doc.child_blocks().next() else {
///     panic!("expected a paragraph");
/// };
///
/// // The parse renders HTML with the default renderer ...
/// assert_eq!(
///     paragraph.content().rendered(),
///     "Use <strong>bold</strong>, <em>italic</em> &amp; <code>code</code> &lt;here&gt;."
/// );
///
/// // ... and the same parsed content can be folded through another renderer
/// // afterwards, with no need to parse again.
/// assert_eq!(
///     paragraph.content().render_with(&MarkdownRenderer),
///     "Use **bold**, _italic_ & `code` <here>."
/// );
///
/// // Alternatively, install the renderer on the parser so that it drives the
/// // rendering performed during the parse itself.
/// let doc = Parser::default()
///     .with_inline_renderer(MarkdownRenderer)
///     .parse(source);
/// let paragraph = doc.child_blocks().next().unwrap();
/// assert_eq!(
///     paragraph.rendered_content(),
///     Some("Use **bold**, _italic_ & `code` <here>.")
/// );
/// ```
pub trait InlineRenderer: Debug + Send + Sync {
    /// Renders the substitution for a special character.
    ///
    /// The renderer should write the appropriate rendering to `dest`.
    fn render_special_character(
        &self,
        type_: SpecialCharacter,
        context: &RenderContext,
        dest: &mut String,
    ) {
        DEFAULT_HTML_RENDERER.render_special_character(type_, context, dest);
    }

    /// Renders a formatted span — a [`Styled`] node, which is what the
    /// [quotes substitution] recognizes.
    ///
    /// The node says what kind of span this is
    /// ([`variant`](Styled::variant), [`form`](Styled::form)) and carries its
    /// [`id`](Styled::id), [`roles`](Styled::roles), and full attribute list
    /// ([`attrs`](Styled::attrs)). `body` is the span's content *rendered* —
    /// the fold of [`Styled::children`] — which is why it arrives alongside
    /// the node rather than on it.
    ///
    /// The renderer should write the appropriate rendering to `dest`.
    ///
    /// [quotes substitution]: https://docs.asciidoctor.org/asciidoc/latest/subs/quotes/
    fn render_styled(
        &self,
        styled: &Styled<'_>,
        body: &str,
        context: &RenderContext,
        dest: &mut String,
    ) {
        DEFAULT_HTML_RENDERER.render_styled(styled, body, context, dest);
    }

    /// Renders an inline [STEM] expression (`stem:[…]`, `asciimath:[…]`,
    /// `latexmath:[…]`).
    ///
    /// The expression to emit is the node's [`value`](Stem::value), which
    /// already has the macro's substitutions applied; its
    /// [`notation`](Stem::notation) says which math delimiters to wrap it in.
    ///
    /// The renderer should write the appropriate rendering to `dest`.
    ///
    /// [STEM]: https://docs.asciidoctor.org/asciidoc/latest/stem/
    fn render_stem(&self, stem: &Stem<'_>, context: &RenderContext, dest: &mut String) {
        DEFAULT_HTML_RENDERER.render_stem(stem, context, dest);
    }

    /// Renders the content of a [character replacement].
    ///
    /// The renderer should write the appropriate rendering to `dest`.
    ///
    /// [character replacement]: https://docs.asciidoctor.org/asciidoc/latest/subs/replacements/
    fn render_character_replacement(
        &self,
        type_: CharacterReplacementType,
        context: &RenderContext,
        dest: &mut String,
    ) {
        DEFAULT_HTML_RENDERER.render_character_replacement(type_, context, dest);
    }

    /// Renders a line break.
    ///
    /// The renderer should write an appropriate rendering of line break to
    /// `dest`.
    ///
    /// This is used in the implementation of [post-replacement substitutions].
    ///
    /// [post-replacement substitutions]: https://docs.asciidoctor.org/asciidoc/latest/subs/post-replacements/
    fn render_line_break(&self, context: &RenderContext, dest: &mut String) {
        DEFAULT_HTML_RENDERER.render_line_break(context, dest);
    }

    /// Renders an image.
    ///
    /// The renderer should write an appropriate rendering of the specified
    /// image to `dest`.
    fn render_image(&self, image: &Image<'_>, context: &RenderContext, dest: &mut String) {
        DEFAULT_HTML_RENDERER.render_image(image, context, dest);
    }

    /// Construct a URI reference or data URI to the target image.
    ///
    /// If the `target_image_path` is a URI reference, then leave it untouched.
    ///
    /// The `target_image_path` is resolved relative to the directory retrieved
    /// from the specified document-scoped attribute key, if provided.
    ///
    /// If the `data-uri` attribute is set on the document and the safe mode is
    /// below `SafeMode::Secure`, the image is embedded as a
    /// `data:<mime>;base64,…` URI by reading its bytes through the
    /// [`ImageFileHandler`](crate::parser::ImageFileHandler); otherwise (or
    /// when no handler is registered) a normalized relative path (i.e.,
    /// URL) is returned. A target that is itself a URI is never embedded.
    ///
    /// ## Parameters
    ///
    /// * `target_image_path`: path to the target image
    /// * `asset_dir_key`: If provided, the attribute key used to look up the
    ///   directory where the image is located. If not provided, `imagesdir` is
    ///   used.
    /// * `context`: The document state as of the point in the document this
    ///   image came from — see [`RenderContext`]
    ///
    /// ## Return
    ///
    /// Returns a string reference or data URI for the target image that can be
    /// safely used in an image tag.
    fn image_uri(
        &self,
        target_image_path: &str,
        asset_dir_key: Option<&str>,
        context: &RenderContext,
    ) -> String {
        DEFAULT_HTML_RENDERER.image_uri(target_image_path, asset_dir_key, context)
    }

    /// Renders an icon.
    ///
    /// The renderer should write an appropriate rendering of the specified
    /// icon to `dest`.
    fn render_icon(&self, icon: &Image<'_>, context: &RenderContext, dest: &mut String) {
        DEFAULT_HTML_RENDERER.render_icon(icon, context, dest);
    }

    /// Construct a reference or data URI to an icon image for the specified
    /// icon name.
    ///
    /// The target image path is derived from the icon name. If the name already
    /// carries a file extension, it is used verbatim; otherwise the value of
    /// the `icontype` attribute (defaulting to `png`) is appended. In both
    /// cases the path is resolved relative to the `iconsdir` attribute.
    /// This mirrors the icon macro's image mode, where `icontype` is only
    /// consulted when the icon type must be inferred (i.e. the target has
    /// no file extension).
    ///
    /// The target image path is then passed through the `image_uri()` method.
    /// If the `data-uri` attribute is set on the document, the image will be
    /// safely converted to a data URI.
    ///
    /// The return value of this method can be safely used in an image tag.
    fn icon_uri(&self, name: &str, _attrlist: &Attrlist, context: &RenderContext) -> String {
        let icon = if has_extname(name) {
            name.to_owned()
        } else {
            let icontype = context
                .attribute_value("icontype")
                .as_str()
                .unwrap_or("png")
                .to_owned();

            format!("{name}.{icontype}")
        };

        self.image_uri(&icon, Some("iconsdir"), context)
    }

    /// Renders a link.
    ///
    /// The renderer should write an appropriate rendering of the specified
    /// link, to `dest`.
    fn render_link(
        &self,
        link: &Ref<'_>,
        link_text: &str,
        context: &RenderContext,
        dest: &mut String,
    ) {
        DEFAULT_HTML_RENDERER.render_link(link, link_text, context, dest);
    }

    /// Renders an [`Anchor`].
    ///
    /// The renderer should write an appropriate rendering of the anchor, with
    /// its [`id`](Anchor::id), to `dest`.
    ///
    /// `reftext` is the anchor's reference text *rendered* — the fold of
    /// [`Anchor::reftext`] — which is why it arrives alongside the node rather
    /// than on it. Only some renderers use it (the built-in HTML one does not).
    /// It is `None` when the node carries no reference text, and always `None`
    /// for a [bibliography](Anchor::is_bibliography) anchor, whose label is
    /// rendered into the flow as the sibling nodes that follow this one.
    fn render_anchor(
        &self,
        anchor: &Anchor<'_>,
        reftext: Option<&str>,
        context: &RenderContext,
        dest: &mut String,
    ) {
        DEFAULT_HTML_RENDERER.render_anchor(anchor, reftext, context, dest);
    }

    /// Renders a cross-reference.
    ///
    /// When [`XrefRenderParams::resolved`] is `Some`, the reference resolved to
    /// a destination; the renderer should link to it. When it is `None`, the
    /// reference could not be resolved and the renderer should emit a sensible
    /// fallback (e.g. a link to the raw target with bracketed text).
    fn render_xref(&self, params: &XrefRenderParams, context: &RenderContext, dest: &mut String) {
        DEFAULT_HTML_RENDERER.render_xref(params, context, dest);
    }

    /// Renders a cross-reference that stands in the text of a link, or of
    /// another cross-reference: `https://example.org[see <<install>>]`.
    ///
    /// One HTML link cannot hold another, so the renderer should write only the
    /// text that [`render_xref`](Self::render_xref) would link. The default
    /// does that, in HTML, so a renderer that overrides `render_xref` alone
    /// writes no nested link. Override both if you change the text of a
    /// reference, or write another format.
    ///
    /// `params` is what `render_xref` would get. The window and the roles in it
    /// belong to a link that is not written.
    fn render_xref_in_link(
        &self,
        params: &XrefRenderParams,
        context: &RenderContext,
        dest: &mut String,
    ) {
        DEFAULT_HTML_RENDERER.render_xref_in_link(params, context, dest);
    }

    /// Renders a [callout] number that annotates a line in a verbatim block.
    ///
    /// The renderer should write an appropriate rendering of the callout's
    /// [`number`](crate::inlines::Callout::number) to `dest`. The rendering
    /// typically depends on whether font-based or image-based icons are
    /// enabled (via the `icons` document attribute, read off `context`); when
    /// they are not, the node's [`guard`](crate::inlines::Callout::guard) says
    /// which comment characters hid the callout in the raw source and should
    /// be preserved around it.
    ///
    /// [callout]: https://docs.asciidoctor.org/asciidoc/latest/verbatim/callouts/
    fn render_callout(&self, callout: &Callout<'_>, context: &RenderContext, dest: &mut String) {
        DEFAULT_HTML_RENDERER.render_callout(callout, context, dest);
    }

    /// Renders an [index term].
    ///
    /// A *flow* (visible) index term (`visible_term` is `Some`) appears in the
    /// flow of text, so the renderer should write that text to `dest`. A
    /// *concealed* index term (`visible_term` is `None`) does not appear in
    /// the rendered text, so the renderer should typically write nothing.
    ///
    /// `visible_term` is the term's shown text *rendered* — the fold of
    /// [`IndexTerm::children`](crate::inlines::IndexTerm), which is why it
    /// arrives alongside the node rather than on it.
    ///
    /// Note that the built-in HTML5 converter never builds an index catalog;
    /// index terms only contribute markup in output formats (such as DocBook or
    /// PDF) that generate an index.
    ///
    /// # Reading the term's levels
    ///
    /// The node is passed so that a backend which *does* build an index has
    /// somewhere to read the term from. Its [`terms`](IndexTerm::terms) holds
    /// the authored primary, secondary and tertiary levels of a concealed
    /// `indexterm:[p, s, t]` or `(((p, s, t)))`, and the shown term of a flow
    /// one, as already-substituted strings. It is empty when the term's text
    /// contains markup only the fold can produce, such as `((*tiger*))`; see
    /// that field for the details.
    ///
    /// [index term]: https://docs.asciidoctor.org/asciidoc/latest/sections/user-index/
    fn render_index_term(
        &self,
        index_term: &IndexTerm<'_>,
        visible_term: Option<&str>,
        context: &RenderContext,
        dest: &mut String,
    ) {
        DEFAULT_HTML_RENDERER.render_index_term(index_term, visible_term, context, dest);
    }

    /// Renders a [UI macro] — a [`Ui`] node: a keyboard shortcut
    /// (`kbd:[Ctrl+T]`), a button (`btn:[Save]`), or a menu selection
    /// (`menu:File[Save As]`).
    ///
    /// The node's [`kind`](Ui::kind) says which macro this is and carries its
    /// parsed contents, all in already-substituted form (see [`Ui`]):
    ///
    /// * [`UiKind::Keyboard`] holds one entry per key. A single entry is a lone
    ///   key; several form a key sequence.
    /// * [`UiKind::Button`] holds the button label.
    /// * [`UiKind::Menu`] holds the top-level menu name, zero or more
    ///   intermediate submenu names (outermost first), and the final item
    ///   (`None` for a bare menu reference such as `menu:File[]`).
    ///
    /// [`UiKind`] is `non_exhaustive`, so an override that handles only some
    /// kinds should delegate the rest — including any kind added later — to
    /// [`HtmlInlineRenderer`], as the [`render_styled`](Self::render_styled)
    /// example does for the style variants it leaves alone.
    ///
    /// The built-in HTML renderer reads the `icons` document attribute off
    /// `context` to choose the caret between menu levels.
    ///
    /// The renderer should write the appropriate rendering to `dest`.
    ///
    /// [UI macro]: https://docs.asciidoctor.org/asciidoc/latest/macros/ui-macros/
    fn render_ui(&self, ui: &Ui<'_>, context: &RenderContext, dest: &mut String) {
        DEFAULT_HTML_RENDERER.render_ui(ui, context, dest);
    }

    /// Renders the inline reference produced by a [`footnote`] macro.
    ///
    /// The footnote's *text* is not rendered here (it is extracted to the
    /// document's footnote list); this method renders only the superscript
    /// marker that appears in the flow of text and links to the footnote.
    ///
    /// There are three cases the renderer must distinguish, all readable off
    /// the node:
    ///
    /// * A *defining* occurrence ([`is_reference`] is `false`): the footnote
    ///   introduces new text. It always carries its
    ///   [`number`](crate::inlines::Footnote::number), and when it was given an
    ///   [`id`](crate::inlines::Footnote::id) the marker takes an anchor of its
    ///   own.
    /// * A *reference* to an earlier footnote ([`is_reference`] is `true`,
    ///   `number` is `Some`): a later occurrence (`footnote:id[]`) reusing an
    ///   existing footnote's number, with no anchor of its own.
    /// * An *unresolved* reference ([`is_reference`] is `true`, `number` is
    ///   `None`): the ID was never defined, and the renderer should emit a
    ///   visible error marker built from the node's own `id`.
    ///
    /// [`is_reference`]: crate::inlines::Footnote::is_reference
    ///
    /// [`footnote`]: https://docs.asciidoctor.org/asciidoc/latest/macros/footnote/
    fn render_footnote(&self, footnote: &Footnote<'_>, context: &RenderContext, dest: &mut String) {
        DEFAULT_HTML_RENDERER.render_footnote(footnote, context, dest);
    }
}

/// Specifies which special character is being replaced in a call to
/// [`InlineRenderer::render_special_character`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SpecialCharacter {
    /// Replace `<` character.
    Lt,

    /// Replace `>` character.
    Gt,

    /// Replace `&` character.
    Ampersand,
}

/// Specifies which [character replacement] is being rendered.
///
/// [character replacement]: https://docs.asciidoctor.org/asciidoc/latest/subs/replacements/
///
/// This enum is `non_exhaustive`: further replacement types may be recognized
/// as the parser grows, so a host matching on it needs a catch-all arm.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
#[non_exhaustive]
pub enum CharacterReplacementType {
    /// Copyright `(C)`.
    Copyright,

    /// Registered `(R)`.
    Registered,

    /// Trademark `(TM)`.
    Trademark,

    /// Em-dash surrounded by spaces ` -- `.
    EmDashSurroundedBySpaces,

    /// Em-dash without space `--`.
    EmDashWithoutSpace,

    /// Ellipsis `...`.
    Ellipsis,

    /// Single right arrow `->`.
    SingleRightArrow,

    /// Double right arrow `=>`.
    DoubleRightArrow,

    /// Single left arrow `<-`.
    SingleLeftArrow,

    /// Double left arrow `<=`.
    DoubleLeftArrow,

    /// Typographic apostrophe `'` within a word.
    TypographicApostrophe,

    /// Character reference `&___;`.
    CharacterReference(String),
}

/// Provides parameters for rendering a cross-reference.
///
/// A cross-reference is a [`Ref`] node in the inline tree, but unlike
/// [`render_link`](InlineRenderer::render_link),
/// [`render_xref`](InlineRenderer::render_xref) cannot take that node: a
/// cross-reference is also rendered *after* the tree it came from is gone — one
/// inside a footnote's text is rendered again from a recorded copy once the
/// document's references are resolved. This struct is what both paths can
/// build, so it is what the method takes. It is `non_exhaustive`, so the parser
/// can hand a renderer more about the reference later without changing the
/// method's signature.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct XrefRenderParams<'a> {
    /// The raw, uninterpreted cross-reference target as written in the source.
    pub target: &'a str,

    /// Explicit link text supplied in the cross-reference, if any.
    pub provided_text: Option<&'a str>,

    /// Target window selection from a `window` attribute on the `xref:` macro
    /// (e.g. `_blank`), or `None`. When `_blank`, the renderer also emits
    /// `rel="noopener"`, mirroring the link macro.
    pub window: Option<&'a str>,

    /// Whether the `xref:` macro has the `nofollow` option. A renderer adds
    /// `rel="nofollow"` for it, but only to a reference to another document
    /// (see [`names_another_document`](Self::names_another_document)).
    pub nofollow: bool,

    /// Whether the `xref:` macro has the `noopener` option, which adds
    /// `rel="noopener"` to a reference with a [`window`](Self::window), but
    /// only to a reference to another document (see
    /// [`names_another_document`](Self::names_another_document)).
    pub noopener: bool,

    /// Roles supplied via a `role` attribute on the `xref:` macro. Empty when
    /// none were given.
    ///
    /// The same element type as [`Ref::roles`], which a cross-reference node
    /// carries them in.
    pub roles: &'a [CowStr<'a>],

    /// The cross-reference text style in effect for this reference (from the
    /// `xrefstyle=` macro attribute or the document-wide `xrefstyle`). `None`
    /// when `xrefstyle` is unset, in which case the target's reference text is
    /// used verbatim.
    pub xrefstyle: Option<XrefStyle>,

    /// The destination the parser derived from the target itself, for a
    /// target that names a document; `None` for a reference to an element
    /// within the current document.
    ///
    /// This is what the reference renders as when
    /// [`resolved`](Self::resolved) is `None`: such a target is not
    /// unresolved, it simply resolves without the catalog's help.
    pub derived: Option<&'a DerivedReference>,

    /// The resolved destination, or `None` if the reference is unresolved.
    pub resolved: Option<&'a ResolvedReference>,
}

impl XrefRenderParams<'_> {
    /// Returns `true` if the target names another document, rather than an
    /// element of the current document or the current document as a whole.
    pub fn names_another_document(&self) -> bool {
        self.derived
            .is_some_and(|derived| !derived.href.starts_with('#'))
    }
}

/// Joins a slice of [`CowStr`]s with `sep`.
///
/// The node fields this renderer receives (a keyboard macro's keys, a menu's
/// submenu path) are `CowStr` slices rather than `String` ones, so that the
/// fold hands them over exactly as the node holds them instead of
/// materializing a `Vec<String>` for every such node. `[T]::join` needs
/// `Borrow<str>`, which `CowStr` does not implement, so the borrow is taken
/// explicitly here.
fn join_cow_strs(parts: &[CowStr<'_>], sep: &str) -> String {
    parts
        .iter()
        .map(CowStr::as_ref)
        .collect::<Vec<&str>>()
        .join(sep)
}

/// Implementation of [`InlineRenderer`] that renders substitutions
/// for common HTML-based applications.
///
/// Construct one with [`HtmlInlineRenderer::new()`] or
/// [`HtmlInlineRenderer::default()`]. The type is `#[non_exhaustive]`, so it
/// cannot be built with a struct literal outside this crate; that leaves room
/// to add configuration to it later without breaking downstream code.
#[derive(Clone, Copy, Debug, Default)]
#[non_exhaustive]
pub struct HtmlInlineRenderer {}

/// The shared HTML renderer to which [`InlineRenderer`]'s default
/// method bodies delegate. It is stateless, so a single `const` instance serves
/// every delegation.
const DEFAULT_HTML_RENDERER: HtmlInlineRenderer = HtmlInlineRenderer::new();

impl HtmlInlineRenderer {
    /// Creates a new HTML inline renderer.
    #[must_use]
    pub const fn new() -> Self {
        Self {}
    }

    /// Resolve an image target to a `src`/`data` reference, honoring a
    /// macro-level `imagesdir` attribute.
    ///
    /// A named `imagesdir` attribute _on the image macro itself_ overrides the
    /// document `imagesdir` for this one image (Asciidoctor 2.1+). When it is
    /// absent, resolution falls back to [`image_uri`], which uses the document
    /// `imagesdir`. As with the document attribute, an absolute-URL target
    /// ignores the base entirely.
    ///
    /// `embed` says whether [`image_uri`] may answer with a `data:` URI. An
    /// inline SVG passes `false`: it needs the path to the file, which is what
    /// [`SvgContext::target`] promises a handler.
    ///
    /// `restored_target_ranges` names the byte ranges of `target` restored
    /// from a masked passthrough or STEM expression (see
    /// [`Image::restored_target_ranges`](crate::inlines::Image)). Resolution
    /// runs with
    /// each of them — and each restored range of the macro-level `imagesdir`
    /// value — replaced by an index-keyed `\u{96}`*n*`\u{97}` token, the
    /// bodies spliced back into the resolved path afterwards. The sentinel is
    /// chosen so `web_path` only ever sees an opaque token (no space to
    /// percent-encode, no backslash to posixify, no `/` or `.` for the
    /// segment arithmetic to read), and `Passthroughs::restore_to`
    /// splices the body into the finished `src` — so a fold over restored
    /// values reproduces the same bytes, identically on every platform.
    ///
    /// [`image_uri`]: InlineRenderer::image_uri
    fn image_src(
        &self,
        target: &str,
        restored_target_ranges: &[std::ops::Range<usize>],
        attrlist: &Attrlist,
        embed: bool,
        context: &RenderContext,
    ) -> String {
        let resolve = |target: &str| {
            if embed {
                self.image_uri(target, None, context)
            } else {
                image_web_path(target, None, context)
            }
        };

        match attrlist.named_attribute("imagesdir") {
            Some(imagesdir) => {
                let dir_ranges = imagesdir.restored_value_ranges();

                if restored_target_ranges.is_empty() && dir_ranges.is_empty() {
                    return normalize_web_path(target, context, Some(imagesdir.value()), true);
                }

                // The two masked values flow into one joined path, so their
                // tokens share one numbering — the directory's first, since
                // `web_path` prepends the start path and the splice is one
                // left-to-right pass.
                let (masked_dir, mut bodies) =
                    mask_restored_ranges(imagesdir.value(), dir_ranges, 0);

                let (masked_target, target_bodies) =
                    mask_restored_ranges(target, restored_target_ranges, bodies.len());

                bodies.extend(target_bodies);

                splice_restored_bodies(
                    &normalize_web_path(&masked_target, context, Some(&masked_dir), true),
                    &bodies,
                )
            }

            None => {
                if restored_target_ranges.is_empty() {
                    return resolve(target);
                }

                let (masked_target, bodies) =
                    mask_restored_ranges(target, restored_target_ranges, 0);

                splice_restored_bodies(&resolve(&masked_target), &bodies)
            }
        }
    }
}

/// Resolves an image target to a normalized web path under the directory that
/// the `asset_dir_key` attribute names (`imagesdir` by default), without ever
/// embedding the image as a `data:` URI.
fn image_web_path(target: &str, asset_dir_key: Option<&str>, context: &RenderContext) -> String {
    let asset_dir = context.attribute_value(asset_dir_key.unwrap_or("imagesdir"));
    normalize_web_path(target, context, asset_dir.as_str(), true)
}

/// Replaces each of `ranges` — ascending, non-overlapping byte ranges of
/// `value` — with an index-keyed `\u{96}`*n*`\u{97}` token, numbered from
/// `first_index`, returning the masked text alongside the bodies the tokens
/// stand for.
///
/// The token is an opaque run carrying no space, separator, or dot — the
/// shape `web_path` resolves cleanly — so [`splice_restored_bodies`] then
/// restores each body exactly where `Passthroughs::restore_to` splices its
/// own. A range that does not fall on
/// `value`'s character boundaries (no caller produces one) is skipped rather
/// than split.
fn mask_restored_ranges<'v>(
    value: &'v str,
    ranges: &[std::ops::Range<usize>],
    first_index: usize,
) -> (String, Vec<&'v str>) {
    let mut masked = String::with_capacity(value.len());
    let mut bodies: Vec<&'v str> = Vec::with_capacity(ranges.len());
    let mut cursor = 0usize;

    for range in ranges {
        let Some(body) = value.get(range.start..range.end) else {
            continue;
        };

        masked.push_str(value.get(cursor..range.start).unwrap_or_default());
        masked.push_str(&format!("\u{96}{n}\u{97}", n = first_index + bodies.len()));
        bodies.push(body);
        cursor = range.end;
    }

    masked.push_str(value.get(cursor..).unwrap_or_default());

    (masked, bodies)
}

/// Splices each of `bodies` over its own index-keyed `\u{96}`*n*`\u{97}`
/// token in `resolved`, one left-to-right pass, and returns the result.
///
/// Index-keyed exactly as
/// `Passthroughs::restore_to` is:
/// each token is sought only in the bytes after the previous splice, so a body
/// that itself carries sentinel-shaped bytes is never re-matched as a later
/// token, and a token the resolution dropped (a segment its `..` arithmetic
/// consumed) is simply not found — the ones after it still restore, keyed by
/// their own index.
fn splice_restored_bodies(resolved: &str, bodies: &[&str]) -> String {
    let mut out = String::with_capacity(resolved.len());
    let mut rest = resolved;

    for (n, body) in bodies.iter().enumerate() {
        let token = format!("\u{96}{n}\u{97}");

        if let Some(pos) = rest.find(&token) {
            out.push_str(rest.get(..pos).unwrap_or_default());
            out.push_str(body);
            rest = rest.get(pos + token.len()..).unwrap_or_default();
        }
    }

    out.push_str(rest);
    out
}

impl InlineRenderer for HtmlInlineRenderer {
    fn render_special_character(
        &self,
        type_: SpecialCharacter,
        _context: &RenderContext,
        dest: &mut String,
    ) {
        match type_ {
            SpecialCharacter::Lt => {
                dest.push_str("&lt;");
            }
            SpecialCharacter::Gt => {
                dest.push_str("&gt;");
            }
            SpecialCharacter::Ampersand => {
                dest.push_str("&amp;");
            }
        }
    }

    fn render_styled(
        &self,
        styled: &Styled<'_>,
        body: &str,
        _context: &RenderContext,
        dest: &mut String,
    ) {
        let attrlist = &styled.attrs;

        let id: Option<&str> = styled
            .id
            .as_deref()
            .or_else(|| attrlist.nth_attribute(1).and_then(|attr1| attr1.id()));

        let roles: Vec<&str> = attrlist.quoted_text_class_entries(id.is_some());

        match styled.variant {
            StyleVariant::Strong => {
                wrap_body_in_html_tag("strong", id, roles, body, dest);
            }

            StyleVariant::DoubleQuote => {
                dest.push_str("&#8220;");
                dest.push_str(body);
                dest.push_str("&#8221;");
            }

            StyleVariant::SingleQuote => {
                dest.push_str("&#8216;");
                dest.push_str(body);
                dest.push_str("&#8217;");
            }

            StyleVariant::Code => {
                wrap_body_in_html_tag("code", id, roles, body, dest);
            }

            StyleVariant::Emphasis => {
                wrap_body_in_html_tag("em", id, roles, body, dest);
            }

            StyleVariant::Mark => {
                if roles.is_empty() && id.is_none() {
                    wrap_body_in_html_tag("mark", id, roles, body, dest);
                } else {
                    wrap_body_in_html_tag("span", id, roles, body, dest);
                }
            }

            StyleVariant::Superscript => {
                wrap_body_in_html_tag("sup", id, roles, body, dest);
            }

            StyleVariant::Subscript => {
                wrap_body_in_html_tag("sub", id, roles, body, dest);
            }

            StyleVariant::Unquoted => {
                if roles.is_empty() && id.is_none() {
                    dest.push_str(body);
                } else {
                    wrap_body_in_html_tag("span", id, roles, body, dest);
                }
            }
        }
    }

    fn render_stem(&self, stem: &Stem<'_>, _context: &RenderContext, dest: &mut String) {
        let (open, close) = match stem.notation {
            StemNotation::AsciiMath => (r"\$", r"\$"),
            StemNotation::LatexMath => (r"\(", r"\)"),
        };

        dest.push_str(open);
        dest.push_str(&stem.value);
        dest.push_str(close);
    }

    fn render_character_replacement(
        &self,
        type_: CharacterReplacementType,
        _context: &RenderContext,
        dest: &mut String,
    ) {
        match type_ {
            CharacterReplacementType::Copyright => {
                dest.push_str("&#169;");
            }

            CharacterReplacementType::Registered => {
                dest.push_str("&#174;");
            }

            CharacterReplacementType::Trademark => {
                dest.push_str("&#8482;");
            }

            CharacterReplacementType::EmDashSurroundedBySpaces => {
                dest.push_str("&#8201;&#8212;&#8201;");
            }

            CharacterReplacementType::EmDashWithoutSpace => {
                dest.push_str("&#8212;&#8203;");
            }

            CharacterReplacementType::Ellipsis => {
                dest.push_str("&#8230;&#8203;");
            }

            CharacterReplacementType::SingleLeftArrow => {
                dest.push_str("&#8592;");
            }

            CharacterReplacementType::DoubleLeftArrow => {
                dest.push_str("&#8656;");
            }

            CharacterReplacementType::SingleRightArrow => {
                dest.push_str("&#8594;");
            }

            CharacterReplacementType::DoubleRightArrow => {
                dest.push_str("&#8658;");
            }

            CharacterReplacementType::TypographicApostrophe => {
                dest.push_str("&#8217;");
            }

            CharacterReplacementType::CharacterReference(name) => {
                dest.push('&');
                dest.push_str(&name);
                dest.push(';');
            }
        }
    }

    fn render_line_break(&self, _context: &RenderContext, dest: &mut String) {
        dest.push_str("<br>");
    }

    fn render_image(&self, image: &Image<'_>, context: &RenderContext, dest: &mut String) {
        let attrlist = &image.attrs;
        let target = image.target.as_ref();
        let alt = image.alt.as_deref().unwrap_or_default();

        let alt_encoded = encode_attribute_value(alt.to_owned());

        // The dimension attributes (width, height, and title) are shared by the
        // plain `<img>`, the interactive `<object>`, and the `<object>`'s image
        // fallback. Each fragment carries its own leading space so the pieces
        // concatenate cleanly after `src`/`alt` (or the `data` attribute).
        let mut dimension_attrs = String::new();

        if let Some(width) = image.width.as_deref() {
            dimension_attrs.push_str(&format!(
                r#" width="{width}""#,
                width = encode_attribute_value(width.to_owned())
            ));
        }

        if let Some(height) = image.height.as_deref() {
            dimension_attrs.push_str(&format!(
                r#" height="{height}""#,
                height = encode_attribute_value(height.to_owned())
            ));
        }

        if let Some(title) = attrlist.named_attribute("title") {
            dimension_attrs.push_str(&format!(
                r#" title="{title}""#,
                title = encode_attribute_value(title.value().to_owned())
            ));
        }

        let format = attrlist
            .named_attribute("format")
            .map(|format| format.value());

        // The `inline` and `interactive` SVG options are security-sensitive
        // (they embed file contents or a live `<object>`), so they only take
        // effect below the `Secure` safe mode. In `Secure` mode an SVG image
        // renders as an ordinary `<img>`, matching Ruby Asciidoctor.
        let svg_active = (format == Some("svg") || target.contains(".svg"))
            && context.safe_mode() < SafeMode::Secure;

        // An inline SVG is embedded verbatim and has no meaningful `src`, so a
        // `link=self` on it is left as the literal `self` rather than resolved
        // to a URI (see `render_icon_or_image`). Every other image form does
        // have a `src` (a data URI or web path) that `link=self` resolves to.
        let inline_svg = svg_active && attrlist.has_option("inline");

        // For an inline SVG this is the path its contents are read from, so it
        // must stay a path even when `data-uri` is set.
        let src = self.image_src(
            target,
            &image.restored_target_ranges,
            attrlist,
            !inline_svg,
            context,
        );

        let img = if inline_svg {
            // Embed the SVG contents directly. When the contents cannot be read
            // (no handler is registered, or it cannot find the file), fall back
            // to the alt text, mirroring Ruby Asciidoctor.
            read_svg_contents(
                &src,
                image.width.as_deref(),
                image.height.as_deref(),
                context,
            )
            .unwrap_or_else(|| format!(r#"<span class="alt">{alt}</span>"#, alt = alt))
        } else if svg_active && attrlist.has_option("interactive") {
            // Render an interactive SVG as an `<object>` element so its
            // embedded scripting and links remain live. A
            // `fallback` image (or, failing that, the alt text) is
            // nested inside for user agents that can't display the
            // object.
            let fallback = if let Some(fallback) = attrlist.named_attribute("fallback") {
                // A `fallback=` value restored from a masked construct
                // resolves over its restored ranges masked, exactly as the
                // target does — the one other value this renderer runs
                // through `web_path`.
                let fallback_src = self.image_src(
                    fallback.value(),
                    fallback.restored_value_ranges(),
                    attrlist,
                    true,
                    context,
                );
                format!(
                    r#"<img src="{fallback_src}" alt="{alt_encoded}"{dimension_attrs}>"#,
                    fallback_src = encode_attribute_value(fallback_src)
                )
            } else {
                format!(r#"<span class="alt">{alt}</span>"#, alt = alt)
            };

            format!(
                r#"<object type="image/svg+xml" data="{src}"{dimension_attrs}>{fallback}</object>"#,
                src = encode_attribute_value(src.clone())
            )
        } else {
            format!(
                r#"<img src="{src}" alt="{alt_encoded}"{dimension_attrs}>"#,
                src = encode_attribute_value(src.clone())
            )
        };

        let link_self_href = if inline_svg { None } else { Some(src.as_str()) };

        // A URI-ish target passes through to `src` verbatim (it is never
        // embedded), so a `link=self` resolving to it is author-supplied and
        // subject to the stricter SVG-data-URI check; a plain path target is
        // resolved to a web path or a trusted embedded `data-uri`.
        let self_href_from_uri_target = is_uri_ish(target);

        render_icon_or_image(
            attrlist,
            &img,
            "image",
            link_self_href,
            self_href_from_uri_target,
            dest,
        );
    }

    fn image_uri(
        &self,
        target_image_path: &str,
        asset_dir_key: Option<&str>,
        context: &RenderContext,
    ) -> String {
        let normalized = image_web_path(target_image_path, asset_dir_key, context);

        // Asciidoctor embeds the image as a data URI when the `data-uri`
        // attribute is set and the safe mode is below `SafeMode::Secure`. A
        // target that is itself a URI is never embedded — there is no local
        // file to read — so it passes through as an ordinary web path
        // (Asciidoctor only fetches a remote target under `allow-uri-read`,
        // which this crate does not implement). Otherwise the image's bytes are
        // read through the `ImageFileHandler` and base64-encoded into a
        // `data:<mime>;base64,…` URI.
        //
        // This crate never performs file I/O itself, so an absent handler (or
        // one that cannot find the file) degrades silently to the web path,
        // mirroring how a missing `SvgFileHandler` degrades an inline SVG.
        if context.safe_mode() < SafeMode::Secure
            && context.is_attribute_set("data-uri")
            && !is_uri_ish(target_image_path)
            && let Some(handler) = context.config.image_file_handler.as_ref()
            && let Some(bytes) = handler.resolve_image(&ImageContext::new(&normalized, context))
        {
            let mimetype = data_uri_mimetype(target_image_path);
            let encoded = crate::internal::base64::strict_encode(&bytes);

            return format!("data:{mimetype};base64,{encoded}");
        }

        normalized
    }

    fn render_icon(&self, icon: &Image<'_>, context: &RenderContext, dest: &mut String) {
        let attrlist = &icon.attrs;
        let target = icon.target.as_ref();
        let alt = icon.alt.as_deref().unwrap_or_default();

        // As in `render_image`, a target restored from a masked construct
        // resolves with its restored ranges masked — the whole `icon_uri`
        // computation included, since its extension probe (`has_extname`)
        // must read the same opaque, dot-free sentinel bytes `web_path`'s own
        // probe does — and the bodies splice back in afterwards.
        let src = if icon.restored_target_ranges.is_empty() {
            self.icon_uri(target, attrlist, context)
        } else {
            let (masked_target, bodies) =
                mask_restored_ranges(target, &icon.restored_target_ranges, 0);

            splice_restored_bodies(&self.icon_uri(&masked_target, attrlist, context), &bodies)
        };

        let img = if context.is_attribute_set("icons") {
            let icons = context.attribute_value("icons");
            if let Some(icons) = icons.as_str()
                && icons == "font"
            {
                // Every fragment interpolated into the `class`/`title`
                // attributes below is escaped for the `"` delimiter, mirroring
                // the `alt` handling in the image branch. These values are
                // already special-character-escaped (`< > &`) upstream, but a
                // stray `"` in an author-supplied `target`, `size`, `flip`,
                // `rotate`, or `title` would otherwise break out of its
                // attribute.
                let mut i_class_attrs: Vec<String> = vec![
                    "fa".to_owned(),
                    format!(
                        "fa-{target}",
                        target = encode_attribute_value(target.to_owned())
                    ),
                ];

                if let Some(size) = attrlist.named_or_positional_attribute("size", 1) {
                    i_class_attrs.push(format!(
                        "fa-{size}",
                        size = encode_attribute_value(size.value().to_owned())
                    ));
                }

                if let Some(flip) = attrlist.named_attribute("flip") {
                    i_class_attrs.push(format!(
                        "fa-flip-{flip}",
                        flip = encode_attribute_value(flip.value().to_owned())
                    ));
                } else if let Some(rotate) = attrlist.named_attribute("rotate") {
                    i_class_attrs.push(format!(
                        "fa-rotate-{rotate}",
                        rotate = encode_attribute_value(rotate.value().to_owned())
                    ));
                }

                format!(
                    r##"<i class="{i_class_attr_val}"{title_attr}></i>"##,
                    i_class_attr_val = i_class_attrs.join(" "),
                    title_attr = if let Some(title) = attrlist.named_attribute("title") {
                        format!(
                            r#" title="{title}""#,
                            title = encode_attribute_value(title.value().to_owned())
                        )
                    } else {
                        "".to_owned()
                    }
                )
            } else {
                let mut attrs: Vec<String> = vec![
                    format!(r#"src="{src}""#, src = encode_attribute_value(src.clone())),
                    format!(
                        r#"alt="{alt}""#,
                        alt = encode_attribute_value(alt.to_string())
                    ),
                ];

                if let Some(width) = attrlist.named_attribute("width") {
                    attrs.push(format!(
                        r#"width="{width}""#,
                        width = encode_attribute_value(width.value().to_owned())
                    ));
                }

                if let Some(height) = attrlist.named_attribute("height") {
                    attrs.push(format!(
                        r#"height="{height}""#,
                        height = encode_attribute_value(height.value().to_owned())
                    ));
                }

                if let Some(title) = attrlist.named_attribute("title") {
                    attrs.push(format!(
                        r#"title="{title}""#,
                        title = encode_attribute_value(title.value().to_owned())
                    ));
                }

                format!(
                    "<img {attrs}{void_element_slash}>",
                    attrs = attrs.join(" "),
                    void_element_slash = "",
                )
            }
        } else {
            format!("[{alt}&#93;", alt = alt)
        };

        // `src` is only a real image URI in the image-icon branch (icons
        // enabled and not font-based); the font (`<i>`) and text
        // (`[alt]`) branches have no `src`, so a `link=self` on them
        // stays literal (see `render_icon_or_image`).
        let link_self_href = if context.is_attribute_set("icons")
            && context.attribute_value("icons").as_str() != Some("font")
        {
            Some(src.as_str())
        } else {
            None
        };

        // As in `render_image`: a URI-ish target passes through to the icon
        // `src` verbatim, so a `link=self` resolving to it is author-supplied
        // and gets the stricter SVG-data-URI check.
        let self_href_from_uri_target = is_uri_ish(target);

        render_icon_or_image(
            attrlist,
            &img,
            "icon",
            link_self_href,
            self_href_from_uri_target,
            dest,
        );
    }

    fn render_link(
        &self,
        link: &Ref<'_>,
        link_text: &str,
        _context: &RenderContext,
        dest: &mut String,
    ) {
        let attrlist = &link.attrs;
        let id = attrlist.id();

        // The node's own roles (the `bare` class an auto-recognized URL picks
        // up) come first, then whatever the display text's attribute list
        // spelled out.
        let mut roles: Vec<&str> = link.roles.iter().map(CowStr::as_ref).collect();
        let mut attrlist_roles = attrlist.roles().clone();
        roles.append(&mut attrlist_roles);

        let link = format!(
            r##"<a href="{target}"{id}{class}{title}{link_constraint_attrs}>{link_text}</a>"##,
            // The substitution pipeline has already escaped the special
            // characters (`< > &`) in the target, but that step leaves `"`
            // intact. A stray `"` in the target would otherwise close the
            // `href` attribute and let an author inject further attributes
            // (e.g. an event handler), so escape the quote delimiter here —
            // mirroring the image `alt`/`title` handling.
            target = encode_attribute_value(link.target.to_string()),
            // The `id` and each role are author-supplied for the same reason
            // the `target` is, and reach this attribute by the same route, so
            // they take the same escape — as `render_xref`'s own roles and the
            // icon branch's `class` fragments already do.
            id = if let Some(id) = id {
                format!(r#" id="{id}""#, id = encode_attribute_value(id.to_owned()))
            } else {
                "".to_owned()
            },
            class = if roles.is_empty() {
                "".to_owned()
            } else {
                format!(
                    r#" class="{roles}""#,
                    roles = roles
                        .iter()
                        .map(|role| encode_attribute_value((*role).to_owned()))
                        .collect::<Vec<String>>()
                        .join(" ")
                )
            },
            // Mirrors Asciidoctor's HTML5 converter, which emits
            // `title="#{node.attr 'title'}"` (after the class) when the link
            // carries a `title` attribute.
            title = if let Some(title) = attrlist.named_attribute("title") {
                format!(
                    r#" title="{title}""#,
                    title = encode_attribute_value(title.value().to_owned())
                )
            } else {
                "".to_owned()
            },
            link_constraint_attrs = link_constraint_attrs(attrlist, link.window.as_deref()),
            link_text = link_text,
        );

        dest.push_str(&link);
    }

    fn render_anchor(
        &self,
        anchor: &Anchor<'_>,
        _reftext: Option<&str>,
        _context: &RenderContext,
        dest: &mut String,
    ) {
        dest.push_str("<a id=\"");
        dest.push_str(&anchor.id);
        dest.push_str("\"></a>");
    }

    fn render_xref(&self, params: &XrefRenderParams, _context: &RenderContext, dest: &mut String) {
        let class = if params.roles.is_empty() {
            String::new()
        } else {
            // Roles are author-supplied, so each is escaped before it is joined
            // into the `class` attribute (a stray `"` would otherwise break out
            // of the attribute).
            let roles = params
                .roles
                .iter()
                .map(|role| encode_html_attribute(role))
                .collect::<Vec<_>>()
                .join(" ");
            format!(r#" class="{roles}""#)
        };

        let constraint_attrs = xref_constraint_attrs(params);

        // The `href` is escaped for the `"` delimiter before it is interpolated
        // into the attribute. The destinations are already
        // special-character-escaped (`< > &`) upstream, but a stray `"` in a
        // crafted or unresolved target would otherwise break out of the `href`
        // attribute (see the `class`/roles escaping above).
        let href = match (params.resolved, params.derived) {
            (Some(resolved), _) => encode_attribute_value(resolved.href.clone()),

            // A target that named a document, which no resolver claimed: use
            // the destination derived from the target itself.
            (None, Some(derived)) => encode_attribute_value(derived.href.clone()),

            // Unresolved: link to the raw target, mirroring Asciidoctor's
            // behavior for a missing reference.
            (None, None) => format!("#{}", encode_attribute_value(params.target.to_owned())),
        };

        dest.push_str(&format!(
            r#"<a href="{href}"{class}{constraint_attrs}>{text}</a>"#,
            text = xref_text(params)
        ));
    }

    fn render_xref_in_link(
        &self,
        params: &XrefRenderParams,
        _context: &RenderContext,
        dest: &mut String,
    ) {
        dest.push_str(&xref_text(params));
    }

    fn render_callout(&self, callout: &Callout<'_>, context: &RenderContext, dest: &mut String) {
        let n = callout.number.as_ref();

        if context.attribute_value("icons").as_str() == Some("font") {
            dest.push_str(&format!(
                r#"<i class="conum" data-value="{n}"></i><b>({n})</b>"#
            ));
        } else if context.is_attribute_set("icons") {
            let icontype = context
                .attribute_value("icontype")
                .as_str()
                .unwrap_or("png")
                .to_owned();

            let icon = format!("callouts/{n}.{icontype}");
            let src = self.image_uri(&icon, Some("iconsdir"), context);

            dest.push_str(&format!(r#"<img src="{src}" alt="{n}">"#));
        } else {
            match &callout.guard {
                CalloutGuard::Xml => {
                    dest.push_str(&format!(r#"&lt;!--<b class="conum">({n})</b>--&gt;"#));
                }

                CalloutGuard::LineComment(prefix) => {
                    dest.push_str(prefix.as_ref());
                    dest.push_str(&format!(r#"<b class="conum">({n})</b>"#));
                }
            }
        }
    }

    fn render_index_term(
        &self,
        _index_term: &IndexTerm<'_>,
        visible_term: Option<&str>,
        _context: &RenderContext,
        dest: &mut String,
    ) {
        // The HTML5 converter does not generate an index, so a concealed index
        // term produces no output and a flow index term renders only its
        // visible term text. The node itself is unused *here* — it is passed
        // so that a backend which does build an index has somewhere to read
        // the term from; see the trait method's own docs for what that node
        // carries.
        if let Some(term) = visible_term {
            dest.push_str(term);
        }
    }

    fn render_ui(&self, ui: &Ui<'_>, context: &RenderContext, dest: &mut String) {
        match &ui.kind {
            UiKind::Button(text) => {
                dest.push_str(&format!(r#"<b class="button">{text}</b>"#));
            }

            UiKind::Keyboard(keys) => {
                if let [key] = keys.as_slice() {
                    dest.push_str(&format!("<kbd>{key}</kbd>"));
                } else {
                    // The visual separator is always `+`, even when the source
                    // used a comma delimiter (e.g. `kbd:[Ctrl,T]`). This
                    // matches Asciidoctor's HTML5 output, where the delimiter
                    // only selects how keys are split, not how the sequence is
                    // displayed.
                    dest.push_str(&format!(
                        r#"<span class="keyseq"><kbd>{keys}</kbd></span>"#,
                        keys = join_cow_strs(keys, "</kbd>+<kbd>")
                    ));
                }
            }

            UiKind::Menu {
                menu,
                submenus,
                item,
            } => {
                let menuitem = item.as_deref();
                let caret = if context.attribute_value("icons").as_str() == Some("font") {
                    r#"&#160;<i class="fa fa-angle-right caret"></i> "#
                } else {
                    r#"&#160;<b class="caret">&#8250;</b> "#
                };

                if submenus.is_empty() {
                    if let Some(menuitem) = menuitem {
                        dest.push_str(&format!(
                            r#"<span class="menuseq"><b class="menu">{menu}</b>{caret}<b class="menuitem">{menuitem}</b></span>"#
                        ));
                    } else {
                        dest.push_str(&format!(r#"<b class="menuref">{menu}</b>"#));
                    }
                } else {
                    let submenu_joiner = format!(r#"</b>{caret}<b class="submenu">"#);
                    dest.push_str(&format!(
                        r#"<span class="menuseq"><b class="menu">{menu}</b>{caret}<b class="submenu">{submenus}</b>{caret}<b class="menuitem">{menuitem}</b></span>"#,
                        submenus = join_cow_strs(submenus, &submenu_joiner),
                        menuitem = menuitem.unwrap_or_default(),
                    ));
                }
            }
        }
    }

    fn render_footnote(
        &self,
        footnote: &Footnote<'_>,
        _context: &RenderContext,
        dest: &mut String,
    ) {
        // The three cases `render_footnote`'s own documentation names, read
        // off the node. A defining occurrence always carries its number (see
        // `build_footnote_node`) and folds its own id into the marker's
        // anchor; a reference either reuses an existing footnote's number —
        // never folding an id, matching the string replacer, which rendered a
        // reference's id attribute only for the *defining* occurrence — or,
        // unresolved, displays its own id in an error marker.
        let (index, id, text): (Option<&str>, Option<&str>, &str) = if footnote.is_reference {
            match footnote.number.as_deref() {
                Some(number) => (Some(number), None, ""),
                None => (None, None, footnote.id.as_deref().unwrap_or("")),
            }
        } else {
            (footnote.number.as_deref(), footnote.id.as_deref(), "")
        };

        match index {
            Some(index) if footnote.is_reference => {
                // A reference to an already-defined footnote reuses its number
                // but gets no anchor of its own.
                dest.push_str(&format!(
                    r##"<sup class="footnoteref">[<a class="footnote" href="#_footnotedef_{index}" title="View footnote.">{index}</a>]</sup>"##
                ));
            }

            Some(index) => {
                // A defining occurrence. When the footnote carries an ID, the
                // marker is given a matching anchor so it can be linked to.
                let id_attr = id
                    .map(|id| format!(r#" id="_footnote_{id}""#))
                    .unwrap_or_default();

                dest.push_str(&format!(
                    r##"<sup class="footnote"{id_attr}>[<a id="_footnoteref_{index}" class="footnote" href="#_footnotedef_{index}" title="View footnote.">{index}</a>]</sup>"##
                ));
            }

            None => {
                // An unresolved reference: the ID was never defined.
                dest.push_str(&format!(
                    r#"<sup class="footnoteref red" title="Unresolved footnote reference.">[{text}]</sup>"#
                ));
            }
        }
    }
}

/// Writes an HTML attribute value to `dest`, escaping the double-quote
/// delimiter as `&quot;`.
///
/// A `"` left raw inside a `"…"`-delimited attribute value would terminate the
/// value early and let following text be parsed as additional attributes —
/// attribute injection. Role and id values can carry a literal `"` (for
/// example a single-quoted positional role such as `['a"b']`, or a
/// single-quoted `role='a"b'` named attribute), so escape it here. The `<`,
/// `>`, and `&` characters are left as-is: the surrounding content pipeline
/// already escapes them for the constrained/inline paths, and Asciidoctor
/// deliberately leaves them unescaped for a passthrough attribute list, so
/// re-escaping here would double-escape the former and diverge on the latter.
fn push_attribute_value(dest: &mut String, value: &str) {
    // The overwhelmingly common value carries no `"` at all and is appended
    // as one block copy; only a value that does pays the per-segment walk.
    let mut rest = value;

    while let Some(quote) = rest.find('"') {
        dest.push_str(rest.get(..quote).unwrap_or_default());
        dest.push_str("&quot;");
        rest = rest.get(quote + 1..).unwrap_or_default();
    }

    dest.push_str(rest);
}

fn wrap_body_in_html_tag(
    tag: &'static str,
    id: Option<&str>,
    roles: Vec<&str>,
    body: &str,
    dest: &mut String,
) {
    dest.push('<');
    dest.push_str(tag);

    if let Some(id) = id {
        dest.push_str(" id=\"");
        push_attribute_value(dest, id);
        dest.push('"');
    }

    if !roles.is_empty() {
        let roles = roles.join(" ");
        dest.push_str(" class=\"");
        push_attribute_value(dest, &roles);
        dest.push('"');
    }

    dest.push('>');
    dest.push_str(body);
    dest.push_str("</");
    dest.push_str(tag);
    dest.push('>');
}

fn render_icon_or_image(
    attrlist: &Attrlist,
    img: &str,
    type_: &'static str,
    link_self_href: Option<&str>,
    self_href_from_uri_target: bool,
    dest: &mut String,
) {
    let mut img = img.to_string();

    // The `link` attribute value is used verbatim as the `href`, except that a
    // `link=self` resolves to the image's own `src` (its data URI or web path)
    // when one is available. An inline SVG (and a font/text icon) has no `src`
    // to resolve to, so `link_self_href` is `None` there and the literal `self`
    // is kept.
    //
    // This resolution is a **deliberate divergence**: Asciidoctor 2.0.26 writes
    // the `link` value verbatim for every inline image and icon, so
    // `image:a.png[A,link=self]` gets `href="self"` there. A link to the
    // literal relative path `self` is never what an author means, while a link
    // to the image itself is the common reason to write `link=self`, so the
    // crate keeps resolving it (#1640).
    if let Some(link) = attrlist.named_attribute("link") {
        let is_self = link.value() == "self";

        let href = if is_self {
            link_self_href.unwrap_or("self")
        } else {
            link.value()
        };

        // An explicit `link=` destination whose scheme could execute script is
        // not turned into a live link; the image is rendered without the
        // wrapping anchor. Escaping the `"` delimiter alone would still leave a
        // live `javascript:` URI, so the destination is rejected outright — the
        // same policy the explicit `link:` macro applies, and the macro layer
        // records the accompanying warning. `link=self` resolves to the image's
        // own `src`, which may legitimately be a `data:image/*` URI, so it is
        // checked with the more permissive [`has_dangerous_self_href`] (a
        // `javascript:` or non-image `data:` src — or an author-supplied SVG
        // data URI target — still resolves to a live script URI here and is
        // rejected).
        let rejected = if is_self {
            has_dangerous_self_href(href, self_href_from_uri_target)
        } else {
            has_dangerous_scheme(link.value())
        };

        if !rejected {
            img = format!(
                r#"<a class="image" href="{href}"{link_constraint_attrs}>{img}</a>"#,
                // Both sources of `href` — the image's own `src` (a resolved
                // web path that can carry a stray `"`) and an author-supplied
                // `link=` value — are escaped for the `"` delimiter so neither
                // can break out of the attribute.
                href = encode_attribute_value(href.to_owned()),
                link_constraint_attrs = link_constraint_attrs(attrlist, None)
            );
        }
    }

    let mut roles: Vec<&str> = attrlist.roles();

    if let Some(float) = attrlist.named_attribute("float") {
        roles.insert(0, float.value());
    }

    roles.insert(0, type_);

    dest.push_str(r#"<span class=""#);

    // The wrapper's own `type_` is a literal, but every other role here — an
    // attribute-list role, and a `float=` value — is author-supplied and takes
    // the same quote escape the `href` above and the icon branch's own `class`
    // fragments take.
    dest.push_str(
        &roles
            .iter()
            .map(|role| encode_attribute_value((*role).to_owned()))
            .collect::<Vec<String>>()
            .join(" "),
    );

    dest.push_str(r#"">"#);
    dest.push_str(&img);
    dest.push_str("</span>");
}

fn encode_attribute_value(value: String) -> String {
    value.replace('"', "&quot;")
}

/// Reports whether `target` begins with a URI scheme that can execute script
/// when placed in an `href` — `javascript:`, `data:`, or `vbscript:`.
///
/// The scheme is read from `target` as a browser would read it once the value
/// sits in an `href` attribute (see [`href_as_browser_reads_it`]): character
/// references are decoded, embedded tab and newline characters are dropped,
/// and leading control and space characters are ignored. So
/// `&#106;avascript:…`, `javascript&colon;…`, `java&#09;script:…`, and
/// `"\u{1}javascript:…"` are all still live script URIs and are all rejected.
/// The comparison is ASCII-case-insensitive.
///
/// Escaping the quote delimiter (see [`encode_attribute_value`]) stops an
/// author from breaking out of an attribute, but not from placing a live
/// script URI in an `href`; that requires rejecting the scheme outright. This
/// guards the explicit `link:` macro, the `image:`/`icon:` `link=` attribute,
/// and the destination of an inter-document cross reference. The auto-linker
/// already restricts bare URLs to a safe scheme set
/// (`https?`/`file`/`ftp`/`irc`).
pub(crate) fn has_dangerous_scheme(target: &str) -> bool {
    starts_with_dangerous_scheme(&href_as_browser_reads_it(target))
}

/// The URI schemes [`has_dangerous_scheme`] rejects, lowercase and with their
/// delimiting colon.
const DANGEROUS_SCHEMES: [&str; 3] = ["javascript:", "data:", "vbscript:"];

/// Reports whether `href`, already normalized by [`href_as_browser_reads_it`],
/// begins with one of the [`DANGEROUS_SCHEMES`].
fn starts_with_dangerous_scheme(href: &str) -> bool {
    DANGEROUS_SCHEMES
        .iter()
        .any(|scheme| href.starts_with(scheme))
}

/// Returns `href` as a browser's URL parser sees it when the value is written
/// into an HTML attribute, for the purpose of reading its scheme.
///
/// The steps follow the order in which a browser applies them:
///
/// 1. The HTML tokenizer decodes character references in the attribute value —
///    decimal (`&#106;`) and hexadecimal (`&#x6A;`) numeric references, with or
///    without the closing `;`, and named references (`&colon;`, `&Tab;`). This
///    happens once: `&amp;#106;` decodes to the literal text `&#106;`, not to
///    `j`.
/// 2. The WHATWG URL parser removes every ASCII tab, line feed, and carriage
///    return, wherever it occurs (`java&#09;script:` is `javascript:`).
/// 3. It then strips leading C0 control characters and spaces.
///
/// The result is ASCII-lowercased, since URL schemes are case-insensitive.
///
/// The renderer emits these values without decoding them — a character
/// reference in a target reaches the `href` as written — so the check must
/// decode them itself, or it compares text the browser never sees.
fn href_as_browser_reads_it(href: &str) -> String {
    let decoded = decode_character_references(href);

    let without_tabs_and_newlines: String = decoded
        .chars()
        .filter(|c| !matches!(c, '\t' | '\n' | '\r'))
        .collect();

    without_tabs_and_newlines
        .trim_start_matches(|c: char| c <= ' ')
        .to_ascii_lowercase()
}

/// Decodes every HTML character reference in `value` in a single pass, as the
/// HTML tokenizer does for an attribute value. An `&` that does not begin a
/// recognized reference is kept as-is.
fn decode_character_references(value: &str) -> String {
    let mut decoded = String::with_capacity(value.len());
    let mut rest = value;

    while let Some(amp) = rest.find('&') {
        let (before, _) = rest.split_at(amp);
        decoded.push_str(before);

        // `&` is a single byte, so the byte after it is a character boundary.
        let (_, after_amp) = rest.split_at(amp + 1);

        match decode_one_character_reference(after_amp, &mut decoded) {
            Some(consumed) => rest = after_amp.split_at(consumed).1,

            None => {
                decoded.push('&');
                rest = after_amp;
            }
        }
    }

    decoded.push_str(rest);
    decoded
}

/// Decodes the character reference that `after_amp` (the text following an
/// `&`) begins with, appending its value to `decoded`. Returns the number of
/// bytes of `after_amp` the reference occupies, or `None` (appending nothing)
/// if `after_amp` does not begin one.
fn decode_one_character_reference(after_amp: &str, decoded: &mut String) -> Option<usize> {
    if let Some(numeric) = after_amp.strip_prefix('#') {
        let (radix, digits_and_rest, prefix_len) = match numeric.strip_prefix(['x', 'X']) {
            Some(hex) => (16, hex, 2),
            None => (10, numeric, 1),
        };

        let digits_len = digits_and_rest
            .bytes()
            .take_while(|b| {
                if radix == 16 {
                    b.is_ascii_hexdigit()
                } else {
                    b.is_ascii_digit()
                }
            })
            .count();

        if digits_len == 0 {
            return None;
        }

        let (digits, after_digits) = digits_and_rest.split_at(digits_len);

        // A numeric reference to NUL, to a surrogate, or past the last code
        // point (including one too large to parse at all) decodes to U+FFFD.
        // None of those can form part of a scheme, so the finer points of the
        // HTML spec's remapping (such as the windows-1252 table for
        // `&#128;`–`&#159;`) do not matter here.
        let value = u32::from_str_radix(digits, radix)
            .ok()
            .and_then(char::from_u32)
            .filter(|c| *c != '\0')
            .unwrap_or(char::REPLACEMENT_CHARACTER);

        decoded.push(value);

        // The closing `;` is optional for a numeric reference.
        let semicolon_len = usize::from(after_digits.starts_with(';'));
        return Some(prefix_len + digits_len + semicolon_len);
    }

    let name_len = after_amp
        .bytes()
        .take_while(u8::is_ascii_alphanumeric)
        .count();

    let (name, after_name) = after_amp.split_at(name_len);

    // A named reference that could contribute to a scheme always ends with
    // `;`. (The legacy forms a browser also accepts without one — `&amp`,
    // `&lt`, `&nbsp`, … — decode to characters no scheme can contain.)
    if !after_name.starts_with(';') {
        return None;
    }

    let (_, value) = NAMED_CHARACTER_REFERENCES
        .iter()
        .find(|(candidate, _)| *candidate == name)?;

    decoded.push_str(value);
    Some(name_len + 1)
}

/// The HTML named character references whose values are ASCII — the only ones
/// that can contribute to a URI scheme, its `:` delimiter, or the whitespace
/// the URL parser removes. Every other named reference decodes to a
/// non-ASCII character, which no scheme contains, so leaving it undecoded
/// cannot change the result of [`has_dangerous_scheme`].
const NAMED_CHARACTER_REFERENCES: [(&str, &str); 46] = [
    ("Tab", "\t"),
    ("NewLine", "\n"),
    ("excl", "!"),
    ("quot", "\""),
    ("QUOT", "\""),
    ("num", "#"),
    ("dollar", "$"),
    ("percnt", "%"),
    ("amp", "&"),
    ("AMP", "&"),
    ("apos", "'"),
    ("lpar", "("),
    ("rpar", ")"),
    ("ast", "*"),
    ("midast", "*"),
    ("plus", "+"),
    ("comma", ","),
    ("period", "."),
    ("sol", "/"),
    ("colon", ":"),
    ("semi", ";"),
    ("lt", "<"),
    ("LT", "<"),
    ("equals", "="),
    ("gt", ">"),
    ("GT", ">"),
    ("quest", "?"),
    ("commat", "@"),
    ("lsqb", "["),
    ("lbrack", "["),
    ("bsol", "\\"),
    ("rsqb", "]"),
    ("rbrack", "]"),
    ("Hat", "^"),
    ("lowbar", "_"),
    ("UnderBar", "_"),
    ("grave", "`"),
    ("DiacriticalGrave", "`"),
    ("lcub", "{"),
    ("lbrace", "{"),
    ("verbar", "|"),
    ("vert", "|"),
    ("VerticalLine", "|"),
    ("rcub", "}"),
    ("rbrace", "}"),
    ("fjlig", "fj"),
];

/// Reports whether `href` — the `src` a `link=self` image/icon resolves to —
/// would place a script-capable URI in the wrapping anchor's `href`.
///
/// `link=self` names the image's own `src`, so it cannot simply be run through
/// [`has_dangerous_scheme`]: an embedded image (`data-uri`) legitimately
/// resolves to a `data:image/*` URI, and there is an Asciidoctor-parity test
/// for exactly that. A `data:image/*` source is therefore exempt. Every other
/// dangerous scheme — `javascript:`, `vbscript:`, or a non-image `data:` such
/// as `data:text/html,…` — is never a valid image source, so promoting it into
/// an `href` is rejected: only the anchor is dropped (the harmless `<img src>`
/// is left intact), mirroring the `link=` policy above.
///
/// `from_uri_target` narrows that exemption. It is set when the `src` was
/// passed through verbatim from an author-supplied URI target, rather than
/// resolved from a local file path (a plain web path, or a crate-embedded
/// `data-uri`). A `data:image/svg+xml` document *executes* its embedded script
/// when it is navigated to — which following the `href` on click does — unlike
/// a raster image data URI, which merely displays. An embedded SVG comes from a
/// trusted local file (the parity case) and stays exempt; an author-supplied
/// `data:image/svg…` target is script-navigable and is rejected.
///
/// Every comparison reads `href` as a browser would, exactly as
/// [`has_dangerous_scheme`] does. The trusted-file exemption, though, also
/// requires the *unnormalized* `href` to be spelled as the data URI the crate
/// writes itself (see below): `from_uri_target` is decided on the target as
/// written, so a target that only reads as a data URI once normalized
/// (`&#100;ata:image/svg+xml,…`) is not URI-ish, yet is still author-supplied.
pub(crate) fn has_dangerous_self_href(href: &str, from_uri_target: bool) -> bool {
    let raw_href = href;
    let href = href_as_browser_reads_it(raw_href);

    if !starts_with_dangerous_scheme(&href) {
        return false;
    }

    // A dangerous scheme that is not a `data:image/*` source (`javascript:`,
    // `vbscript:`, `data:text/html`, …) is always rejected: `data:image/*` is
    // the one `data:` form that is a legitimate image source.
    if !href.starts_with("data:image/") {
        return true;
    }

    // A `data:image/*` source is exempt, except an author-supplied SVG data
    // URI, whose script runs when the anchor is followed. SVG is the one image
    // media type that executes embedded script when the URI is opened as a
    // top-level document; raster image data URIs never begin with `svg`.
    if !href.starts_with("data:image/svg") {
        return false;
    }

    // An SVG data URI is trusted only when the crate embedded it from a local
    // file, and the crate writes that one literally, as
    // `data:image/svg+xml;base64,…`. One that reads as an SVG data URI only
    // after decoding a character reference or dropping a control or
    // whitespace character was spelled that way by the author.
    const SVG_DATA_PREFIX: &str = "data:image/svg";

    let embedded_by_the_crate = !from_uri_target
        && raw_href
            .get(..SVG_DATA_PREFIX.len())
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case(SVG_DATA_PREFIX));

    !embedded_by_the_crate
}

/// Escapes a value for safe interpolation into an HTML attribute.
///
/// Unlike [`encode_attribute_value`] (which only guards the quote delimiter to
/// mirror Asciidoctor's image-alt handling), this escapes the full set of
/// characters that could break out of, or corrupt, an attribute value. It is
/// used for author-supplied `xref` `window`/`role` values, which — unlike the
/// hard-coded `window` strings the link macro passes — can contain arbitrary
/// text.
fn encode_html_attribute(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for c in value.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '"' => out.push_str("&quot;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            _ => out.push(c),
        }
    }
    out
}

fn normalize_web_path(
    target: &str,
    context: &RenderContext,
    start: Option<&str>,
    preserve_uri_target: bool,
) -> String {
    if preserve_uri_target && is_uri_ish(target) {
        encode_spaces_in_uri(target)
    } else {
        context.config.path_resolver.web_path(target, start)
    }
}

pub(crate) fn is_uri_ish(path: &str) -> bool {
    path.contains(':') && URI_SNIFF.is_match(path)
}

/// Returns the file extension (including the leading `.`) of the final path
/// segment of `path`, or `None` when that segment carries no extension (its `.`
/// is the first or last character of the segment, or there is no `.`). Mirrors
/// Asciidoctor's `Helpers.extname`.
fn extname(path: &str) -> Option<&str> {
    let segment = path.rsplit(['/', '\\']).next().unwrap_or(path);
    match segment.rfind('.') {
        Some(i) if i > 0 && i < segment.len() - 1 => Some(&segment[i..]),
        _ => None,
    }
}

/// Reports whether the final path segment of `path` carries a file extension.
/// Mirrors Asciidoctor's `Helpers.extname?`, used by the icon macro to decide
/// whether the `icontype` attribute should be appended.
fn has_extname(path: &str) -> bool {
    extname(path).is_some()
}

/// Determines the MIME type for a `data:` URI from the target image's file
/// extension, mirroring Asciidoctor's `generate_data_uri`: `.svg` maps to
/// `image/svg+xml`, any other extension maps to `image/<ext>`, and a target
/// with no extension maps to `application/octet-stream`.
///
/// The `image/<ext>` mapping is verbatim, matching Asciidoctor: `.jpg` yields
/// `image/jpg` (not the IANA-registered `image/jpeg`), while `.jpeg` yields
/// `image/jpeg`. This parity with Asciidoctor is deliberate.
fn data_uri_mimetype(target: &str) -> String {
    match extname(target) {
        Some(".svg") => "image/svg+xml".to_string(),

        // `extname` always includes the leading `.`, which is dropped here.
        Some(ext) => format!("image/{ext}", ext = ext.strip_prefix('.').unwrap_or(ext)),
        None => "application/octet-stream".to_string(),
    }
}

fn encode_spaces_in_uri(s: &str) -> String {
    s.replace(' ', "%20")
}

/// Matches the opening `<svg …>` tag at the start of an SVG document.
///
/// Like Ruby Asciidoctor's equivalent (`/\A<svg[^>]*>/`), the `[^>]*` stops at
/// the first `>`, so a `>` appearing unencoded inside an attribute value would
/// truncate the match. That cannot happen in well-formed XML (where `>` must be
/// written as `&gt;`), so this only affects malformed input, and then only by
/// leaving the opening tag's dimensions unrewritten.
static SVG_START_TAG_RX: LazyLock<Regex> = LazyLock::new(|| {
    #[allow(clippy::unwrap_used)]
    Regex::new(r"\A<svg[^>]*>").unwrap()
});

/// Matches a `width`, `height`, or `style` attribute (with its leading
/// whitespace) so they can be stripped from an SVG's opening tag.
static SVG_SNIFF_WIDTH_HEIGHT_RX: LazyLock<Regex> = LazyLock::new(|| {
    #[allow(clippy::unwrap_used)]
    Regex::new(r#"(?s)\s+(?:width|height|style)=(?:"[^"]*"|'[^']*')"#).unwrap()
});

/// Reads and prepares the raw contents of an SVG file for inline embedding
/// (`image:target.svg[opts=inline]`).
///
/// The SVG contents are supplied by the parser's [`SvgFileHandler`]; when no
/// handler is registered (or it can't find the file) this returns `None` and
/// the caller falls back to rendering the alt text.
///
/// Before returning, the contents are prepared to match Ruby Asciidoctor:
///
/// * any XML preamble or doctype preceding the `<svg>` tag is removed, and
/// * if an explicit `width` and/or `height` was supplied on the macro, the
///   opening `<svg>` tag's own `width`, `height`, and `style` attributes are
///   dropped and the requested dimensions are appended in their place.
///
/// [`SvgFileHandler`]: crate::parser::SvgFileHandler
fn read_svg_contents(
    src: &str,
    width: Option<&str>,
    height: Option<&str>,
    context: &RenderContext,
) -> Option<String> {
    let handler = context.config.svg_file_handler.as_ref()?;
    let mut svg = handler.resolve_svg(&SvgContext::new(src, context))?;

    // Strip anything that precedes the opening `<svg>` tag (e.g. `<?xml … ?>`).
    if svg.starts_with('<')
        && let Some(start) = svg.find("<svg")
        && start > 0
    {
        svg = svg[start..].to_string();
    }

    // Rewrite the opening tag's dimensions only when at least one was supplied.
    if (width.is_some() || height.is_some())
        && let Some(start_tag) = SVG_START_TAG_RX.find(&svg).map(|m| m.as_str().to_string())
    {
        let rest = svg[start_tag.len()..].to_string();

        // Attributes between `<svg` and the closing `>`, with any existing
        // width/height/style removed.
        let inner = &start_tag[4..start_tag.len() - 1];
        let mut new_tag = format!("<svg{}", SVG_SNIFF_WIDTH_HEIGHT_RX.replace_all(inner, ""));

        if let Some(width) = width {
            new_tag.push_str(&format!(r#" width="{width}""#));
        }

        if let Some(height) = height {
            new_tag.push_str(&format!(r#" height="{height}""#));
        }

        new_tag.push('>');
        svg = format!("{new_tag}{rest}");
    }

    Some(svg)
}

/// Detects strings that resemble URIs.
///
/// ## Examples
///
/// * `http://domain`
/// * `https://domain`
/// * `file:///path`
/// * `data:info`
///
/// ## Counter-examples (do not match)
///
/// * `c:/sample.adoc`
/// * `c:\sample.adoc`
static URI_SNIFF: LazyLock<Regex> = LazyLock::new(|| {
    #[allow(clippy::unwrap_used)]
    Regex::new(
        r#"(?x)
        \A                             # Anchor to start of string
        \p{Alphabetic}                 # First character must be a letter
        [\p{Alphabetic}\p{Nd}.+-]+     # Followed by one or more alphanum or . + -
        :                              # Literal colon
        /{0,2}                         # Zero to two slashes
    "#,
    )
    .unwrap()
});

/// Removes the anchor (`<a …>` / `</a>`) tags from `text`, keeping everything
/// between them.
///
/// Used when a cross-reference's link text is drawn from its target's reference
/// text and that reftext itself contains an anchor — an inline link, or a
/// cross-reference embedded in the target's title. HTML forbids nesting an
/// `<a>` inside another, so the inner anchor tags are stripped, leaving their
/// text in place. Mirrors Asciidoctor's `DropAnchorRx = /<(?:a\b[^>]*|\/a)>/`.
///
/// The text of a reference to the current document as a whole is built before
/// rendering, from the document's own title, and has its anchors dropped
/// there, by this same function.
pub(crate) fn drop_anchor_tags(text: &str) -> String {
    // The common case — a reftext with no anchor at all — allocates a plain
    // copy and does no scanning.
    if !text.contains("<a") {
        return text.to_string();
    }

    #[allow(clippy::unwrap_used)]
    static DROP_ANCHOR_RX: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"<(?:a\b[^>]*|/a)>").unwrap());

    DROP_ANCHOR_RX.replace_all(text, "").into_owned()
}

/// The text that a cross-reference shows.
fn xref_text(params: &XrefRenderParams<'_>) -> String {
    match (params.resolved, params.derived) {
        (Some(resolved), _) => {
            // Explicit link text always wins; otherwise use the target's
            // reference text, optionally reformatted by the `xrefstyle`. Empty
            // explicit text (`<<id,>>`) is treated as absent, matching
            // Asciidoctor's fallback to the target's reference text.
            match params.provided_text {
                Some(provided) if !provided.is_empty() => provided.to_string(),
                _ => {
                    // The target's reference text becomes this reference's link
                    // text. When that reftext is itself a title containing a
                    // cross-reference (or an inline link), it carries a nested
                    // `<a>…</a>`; an anchor cannot legally nest inside another,
                    // so the inner anchor tags are dropped (keeping their
                    // text), mirroring Asciidoctor's `DropAnchorRx`. The
                    // bracketed fallback (`[id]`) has no anchors, so stripping
                    // only applies to a resolved reftext.
                    let base = resolved
                        .text
                        .as_deref()
                        .map(drop_anchor_tags)
                        .unwrap_or_else(|| format!("[{target}]", target = params.target));
                    apply_xrefstyle(params.xrefstyle, resolved.signifier.as_ref(), base)
                }
            }
        }

        (None, Some(derived)) => params.provided_text.unwrap_or(&derived.text).to_string(),

        // Unresolved: bracketed text, mirroring Asciidoctor's behavior for a
        // missing reference.
        (None, None) => params
            .provided_text
            .map_or_else(|| format!("[{}]", params.target), str::to_string),
    }
}

/// Builds the display text for a resolved cross-reference under the selected
/// [`XrefStyle`].
///
/// `base` is the target's reference text (its title, when the target has no
/// explicit reftext). Styling applies only when a style is selected *and* the
/// target carries an [`XrefSignifier`] (a numbered section, a chapter, or a
/// captioned block); otherwise `base` is returned unchanged. The HTML
/// conventions live here in the HTML renderer: a title is wrapped in
/// typographic quotes, except a chapter or appendix title, which is emphasized
/// with `<em>` (in every style).
fn apply_xrefstyle(
    style: Option<XrefStyle>,
    signifier: Option<&XrefSignifier>,
    base: String,
) -> String {
    let (Some(style), Some(signifier)) = (style, signifier) else {
        return base;
    };

    // A target with no number to show (an unnumbered chapter, whose signifier
    // has an empty label) gets `basic` text whatever the style, as in
    // Asciidoctor.
    let style = if signifier.label.is_empty() {
        XrefStyle::Basic
    } else {
        style
    };

    match style {
        XrefStyle::Full if signifier.emphasize => {
            format!("{label}, <em>{base}</em>", label = signifier.label)
        }
        XrefStyle::Full => {
            format!("{label}, &#8220;{base}&#8221;", label = signifier.label)
        }
        XrefStyle::Short => signifier.label.clone(),
        XrefStyle::Basic if signifier.emphasize => format!("<em>{base}</em>"),
        XrefStyle::Basic => base,
    }
}

/// Builds the `target`/`rel` attributes for a cross-reference. Mirrors the link
/// macro: a `_blank` window automatically adds `rel="noopener"`.
///
/// The `nofollow` and `noopener` options count only on a reference to another
/// document, as in Asciidoctor.
fn xref_constraint_attrs(params: &XrefRenderParams) -> String {
    let names_another_document = params.names_another_document();

    constraint_attrs(
        params.window.map(encode_html_attribute),
        names_another_document && params.nofollow,
        names_another_document && params.noopener,
    )
}

/// Builds the `target`/`rel` attributes for a link macro.
fn link_constraint_attrs(attrlist: &Attrlist<'_>, window: Option<&str>) -> String {
    let window = attrlist
        .named_attribute("window")
        .map(|a| a.value())
        .or(window);

    constraint_attrs(
        window.map(|window| encode_attribute_value(window.to_owned())),
        attrlist.has_option("nofollow"),
        attrlist.has_option("noopener"),
    )
}

/// Builds the `target`/`rel` attributes that a link and a cross-reference
/// share.
///
/// `window` is author-supplied, so the caller escapes it for an attribute
/// value. A window of `_blank` implies `noopener`. Asciidoctor writes no `rel`
/// at all for a `window` that has only the `nofollow` option.
fn constraint_attrs(window: Option<String>, nofollow: bool, noopener: bool) -> String {
    let Some(window) = window else {
        return if nofollow {
            r#" rel="nofollow""#.to_owned()
        } else {
            String::new()
        };
    };

    let rel = match (window == "_blank" || noopener, nofollow) {
        (true, true) => r#" rel="nofollow noopener""#,
        (true, false) => r#" rel="noopener""#,
        (false, _) => "",
    };

    format!(r#" target="{window}"{rel}"#)
}

#[cfg(test)]
mod tests {
    use super::{
        HtmlInlineRenderer, InlineRenderer, data_uri_mimetype, decode_character_references,
        drop_anchor_tags, encode_html_attribute, extname, has_dangerous_scheme,
        has_dangerous_self_href, has_extname, href_as_browser_reads_it,
    };
    use crate::{
        Span,
        attributes::Attrlist,
        inlines::{SpanForm, StyleVariant, Styled},
        strings::CowStr,
    };

    /// A bare [`Styled`] node of `variant`, with no attributes or children,
    /// carrying `id` when given one.
    fn styled(variant: StyleVariant, id: Option<&'static str>) -> Styled<'static> {
        let location = Span::new("");

        Styled {
            variant,
            form: SpanForm::Constrained,
            id: id.map(CowStr::from),
            roles: Vec::new(),
            attrs: Attrlist::empty(location),
            children: Vec::new(),
            passthrough: None,
            location,
        }
    }

    #[test]
    fn new_default_and_copies_render_alike() {
        // `new()` and `Default` are the public ways to build the renderer (its
        // struct literal is `#[non_exhaustive]`), and it is `Copy` while it
        // stays stateless. All of them must yield the same renderer.
        let from_new = HtmlInlineRenderer::new();
        let from_default = HtmlInlineRenderer::default();
        let copied = from_new;
        #[allow(clippy::clone_on_copy)]
        let cloned = from_default.clone();

        let strong = styled(StyleVariant::Strong, None);
        let context = crate::Parser::default().render_context();
        let render = |renderer: &HtmlInlineRenderer| {
            let mut dest = String::new();
            renderer.render_styled(&strong, "text", &context, &mut dest);
            dest
        };

        let expected = "<strong>text</strong>";
        assert_eq!(render(&from_new), expected);
        assert_eq!(render(&from_default), expected);
        assert_eq!(render(&copied), expected);
        assert_eq!(render(&cloned), expected);
    }

    #[test]
    fn a_mark_carrying_an_id_or_a_role_renders_as_a_span() {
        // Asciidoctor renders `#text#` as `<mark>`, but a *styled* one — given
        // an id or a role — as a `<span>` instead. The builder reaches the same
        // outcome one step earlier, by classifying a `#…#` that carries an
        // attribute list as `Unquoted` rather than `Mark` (see
        // `style_variant`), so no parse ever hands this method a `Mark` with
        // either. That does not make the rule dead: `render_styled` is public,
        // and a caller folding a node it built itself can present exactly that
        // combination — so the reference backend has to answer for it, and this
        // pins the answer.
        let renderer = HtmlInlineRenderer::new();
        let context = crate::Parser::default().render_context();

        let mut dest = String::new();
        renderer.render_styled(
            &styled(StyleVariant::Mark, Some("anchor")),
            "text",
            &context,
            &mut dest,
        );
        assert_eq!(dest, r#"<span id="anchor">text</span>"#);

        // With neither an id nor a role it is a plain `<mark>`, which is the
        // branch every parsed `#text#` takes.
        let mut dest = String::new();
        renderer.render_styled(
            &styled(StyleVariant::Mark, None),
            "text",
            &context,
            &mut dest,
        );
        assert_eq!(dest, "<mark>text</mark>");
    }

    #[test]
    fn extname_extracts_final_segment_extension() {
        // A normal extension on the final path segment.
        assert_eq!(extname("fixtures/dot.gif"), Some(".gif"));
        assert_eq!(extname("circle.svg"), Some(".svg"));

        // A dot in an earlier segment does not count; only the final segment's
        // extension does.
        assert_eq!(extname("a.b/c"), None);

        // A leading or trailing dot in the segment is not an extension.
        assert_eq!(extname(".hidden"), None);
        assert_eq!(extname("trailing."), None);

        // No dot at all.
        assert_eq!(extname("plain"), None);

        // `has_extname` is the boolean form.
        assert!(has_extname("a/b.png"));
        assert!(!has_extname("a.b/c"));
    }

    #[test]
    fn data_uri_mimetype_maps_extension() {
        // `.svg` is special-cased; every other extension maps to `image/<ext>`.
        assert_eq!(data_uri_mimetype("circle.svg"), "image/svg+xml");
        assert_eq!(data_uri_mimetype("fixtures/dot.gif"), "image/gif");
        assert_eq!(data_uri_mimetype("photo.png"), "image/png");

        // The extension is used verbatim (matching Asciidoctor), so `.jpg`
        // yields `image/jpg` rather than the registered `image/jpeg`, while
        // `.jpeg` yields `image/jpeg`.
        assert_eq!(data_uri_mimetype("photo.jpg"), "image/jpg");
        assert_eq!(data_uri_mimetype("photo.jpeg"), "image/jpeg");

        // A target with no extension falls back to a generic binary type.
        assert_eq!(data_uri_mimetype("noext"), "application/octet-stream");
    }

    #[test]
    fn encode_html_attribute_escapes_special_characters() {
        // Each of the four characters that could break out of or corrupt an
        // HTML attribute value is replaced with its entity; ordinary characters
        // pass through untouched.
        assert_eq!(
            encode_html_attribute(r#"a&b"c<d>e"#),
            "a&amp;b&quot;c&lt;d&gt;e"
        );
        assert_eq!(encode_html_attribute("plain"), "plain");
    }

    #[test]
    fn drop_anchor_tags_strips_anchor_markup_keeping_text() {
        // Anchor-free text is returned unchanged.
        assert_eq!(drop_anchor_tags("plain text"), "plain text");

        // A single anchor's tags are removed, keeping the link text.
        assert_eq!(
            drop_anchor_tags(r#"Consult <a href="https://google.com">Google</a>"#),
            "Consult Google"
        );

        // A bracketed cross-reference fallback embedded in a reftext.
        assert_eq!(drop_anchor_tags(r##"B <a href="#a">[a]</a>"##), "B [a]");

        // Multiple anchors are all stripped.
        assert_eq!(
            drop_anchor_tags(r##"<a href="#x">X</a> and <a href="#y">Y</a>"##),
            "X and Y"
        );

        // A `<article>` tag is not an anchor and must be left intact (the `\b`
        // word boundary in the pattern keeps `<a` from matching `<article>`).
        assert_eq!(
            drop_anchor_tags("<article>text</article>"),
            "<article>text</article>"
        );
    }

    #[test]
    fn decodes_decimal_and_hex_numeric_references() {
        assert_eq!(decode_character_references("&#106;&#x6A;&#X6a;"), "jjj");
    }

    #[test]
    fn decodes_a_numeric_reference_without_its_semicolon() {
        // A browser decodes a numeric reference that lacks its closing `;`.
        assert_eq!(decode_character_references("&#106avascript"), "javascript");

        // Hex digits are consumed greedily, as a browser does: `&#x6Aa` is
        // U+06AA, not `j` followed by `a`.
        assert_eq!(decode_character_references("&#x3A//"), "://");
        assert_eq!(decode_character_references("&#x6Aa"), "\u{6AA}");
    }

    #[test]
    fn decodes_leading_zeros_in_a_numeric_reference() {
        assert_eq!(decode_character_references("&#0000106;"), "j");
    }

    #[test]
    fn decodes_an_invalid_numeric_reference_to_the_replacement_character() {
        // NUL, a surrogate, a value past the last code point, and one too large
        // to parse at all.
        assert_eq!(
            decode_character_references("&#0;&#xD800;&#x110000;&#99999999999999;"),
            "\u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD}"
        );
    }

    #[test]
    fn keeps_an_ampersand_that_begins_no_reference() {
        assert_eq!(
            decode_character_references("a & b &# &#x; &#xg; &bogus; &colon"),
            "a & b &# &#x; &#xg; &bogus; &colon"
        );
    }

    #[test]
    fn decodes_named_references() {
        assert_eq!(
            decode_character_references("&Tab;&NewLine;&colon;&fjlig;&amp;"),
            "\t\n:fj&"
        );
    }

    #[test]
    fn decodes_references_in_a_single_pass() {
        // `&amp;#106;` is the literal text `&#106;` to a browser, not `j`.
        assert_eq!(decode_character_references("&amp;#106;"), "&#106;");
    }

    #[test]
    fn normalizes_an_href_as_a_browser_reads_it() {
        assert_eq!(
            href_as_browser_reads_it(" \u{1}&#1;J&#x0D;a\tv\na&#10;S&Tab;cript&colon;x"),
            "javascript:x"
        );
    }

    #[test]
    fn rejects_dangerous_schemes_hidden_behind_character_references() {
        for target in [
            "&#106;avascript:alert(1)",
            "&#x6A;avascript:alert(1)",
            "&#106avascript:alert(1)",
            "javascript&colon;alert(1)",
            "java&#09;script:alert(1)",
            "java&Tab;script:alert(1)",
            "java\tscript:alert(1)",
            "java\r\nscript:alert(1)",
            "&#32;javascript:alert(1)",
            "&#x64;ata:text/html,x",
            "&#118;bscript:x",
        ] {
            assert!(has_dangerous_scheme(target), "{target:?} was not rejected");
        }
    }

    #[test]
    fn allows_targets_whose_references_spell_no_dangerous_scheme() {
        for target in [
            "&amp;#106;avascript:alert(1)",
            "https://example.com/?a=1&amp;b=2",
            "&#104;ttps://example.com",
            "page.html#&#106;avascript:x",
        ] {
            assert!(!has_dangerous_scheme(target), "{target:?} was rejected");
        }
    }

    #[test]
    fn self_href_reads_the_data_uri_as_a_browser_does() {
        // An encoded raster data URI is still exempt; an encoded SVG one from
        // an author-supplied target is still rejected.
        assert!(!has_dangerous_self_href(
            "&#100;ata:image/png;base64,x",
            true
        ));
        assert!(has_dangerous_self_href(
            "&#100;ata:image/&#115;vg+xml,x",
            true
        ));
        assert!(has_dangerous_self_href("&#106;avascript:x", false));
    }

    #[test]
    fn self_href_trusts_only_a_literally_spelled_svg_data_uri() {
        // The crate's own embedded SVG (not from a URI target) is exempt, in
        // either case, since `data_uri_mimetype` keeps the extension's case.
        assert!(!has_dangerous_self_href(
            "data:image/svg+xml;base64,PHN2Zz4=",
            false
        ));

        assert!(!has_dangerous_self_href(
            "data:image/SVG;base64,PHN2Zz4=",
            false
        ));

        // A non-URI-ish target that a browser reads as an SVG data URI is
        // author-supplied however `from_uri_target` was decided.
        for href in [
            "&#100;ata:image/svg+xml,x",
            "&#32;data:image/svg+xml,x",
            "\u{1}data:image/svg+xml,x",
            "da\tta:image/svg+xml,x",
        ] {
            assert!(has_dangerous_self_href(href, false), "{href:?} was trusted");
        }
    }
}
