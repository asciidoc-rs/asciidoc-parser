use std::fmt::Debug;

use crate::{
    Span,
    attributes::Attrlist,
    blocks::{context_accepts_style, is_built_in_context},
    content::{Content, SubstitutionGroup},
    inlines::InlineNode,
    strings::CowStr,
};

/// **Block elements** form the main structure of an AsciiDoc document, starting
/// with the document itself.
///
/// A block element (aka **block**) is a discrete, line-oriented chunk of
/// content in an AsciiDoc document. Once parsed, that chunk of content becomes
/// a block element in the parsed document model. Certain blocks may contain
/// other blocks, so we say that blocks can be nested. The converter visits each
/// block in turn, in document order, converting it to a corresponding chunk of
/// output.
///
/// This trait describes the properties common to every block type in the
/// parsed document model: [`Block`], each of the concrete block structs it
/// wraps, and [`Document`](crate::Document).
///
/// The trait is sealed: it cannot be implemented outside this crate. Bring it
/// into scope to call its methods. (A third-party block type could not be
/// placed in the block tree in any case, and sealing leaves room to add
/// methods to the trait without a breaking change.)
///
/// The trait is dyn-compatible, so a heterogeneous collection of blocks can be
/// handled as `&dyn IsBlock`. Equality is therefore not a supertrait: compare
/// two blocks of the same type with that type's own `PartialEq`/`Eq`
/// implementation (every implementing type has one).
///
/// [`Block`]: crate::blocks::Block
pub trait IsBlock<'src>: Debug + sealed::Sealed<'src> {
    /// Returns the [`ContentModel`] for this block.
    fn content_model(&self) -> ContentModel;

    /// Returns the rendered content for this block, if any.
    ///
    /// Some blocks (especially compound blocks) do not directly contain
    /// content. In such cases, this function will return `None`.
    ///
    /// This content will contain the text _after_ substitutions have been
    /// applied, as produced by the parser's inline renderer (HTML by
    /// default; see
    /// [`Parser::with_inline_renderer`](crate::Parser::with_inline_renderer)).
    fn rendered_content(&self) -> Option<&str> {
        None
    }

    /// Returns the inline AST for this block's content, if any: the structured,
    /// read-only representation of its inline nodes.
    ///
    /// This is the structured counterpart of
    /// [`rendered_content`](Self::rendered_content) — the same blocks
    /// carry each — so a block with no directly-contained content returns
    /// `None` here too.
    ///
    /// Every parse builds the tree, so `Some(&[])` here means a
    /// content-bearing block whose content is *empty* — still distinct from the
    /// `None` a block with no directly-contained content returns.
    /// See [`Content::inlines`](crate::content::Content::inlines) for the
    /// tree's guarantees.
    fn inlines(&self) -> Option<&[InlineNode<'src>]> {
        None
    }

    /// Returns the resolved context for this block.
    ///
    /// A block’s context is also sometimes referred to as a name, such as an
    /// example block, a sidebar block, an admonition block, or a section.
    ///
    /// Every block has a context. The context is often implied by the syntax,
    /// but can be declared explicitly in certain cases. The context is what
    /// distinguishes one kind of block from another. You can think of the
    /// context as the block’s type.
    ///
    /// For that reason, the context is not defined as an enumeration, but
    /// rather as a string type that is optimized for the case where predefined
    /// constants are viable.
    ///
    /// A block's context can be replaced by a block style that matches a
    /// built-in context. Unlike [`raw_context()`], that transformation _is_
    /// performed by this function. As in Asciidoctor, a delimited block adopts
    /// only the styles its delimiter accepts (`[literal]` above `----`, but
    /// not `[quote]`), and a section, list, break, or block macro keeps its
    /// context whatever style is declared above it.
    ///
    /// [`raw_context()`]: Self::raw_context
    fn resolved_context<'a>(&'a self) -> CowStr<'a>
    where
        'src: 'a,
    {
        // A delimited block adopts only the styles its delimiter accepts (see
        // `context_accepts_style`); under any other, it keeps its own context.
        if let Some(declared_style) = self.declared_style()
            && context_accepts_style(&self.raw_context(), declared_style)
        {
            if is_built_in_context(declared_style) {
                return declared_style.into();
            }

            // The `source` style is not itself a context; it specializes the
            // `listing` context (a source block is a listing block with syntax
            // highlighting). A `source` style therefore resolves the context to
            // `listing` — for example, `[source]` placed over a `....` literal
            // block makes it a listing block.
            if declared_style == "source" {
                return "listing".into();
            }

            // The `abstract` style is not itself a context; it specializes the
            // `open` context. Asciidoctor rebuilds an `[abstract]` paragraph as
            // an open block (keeping the simple content model), so the style
            // resolves a paragraph's context to `open`. On any other context
            // (including the `--` delimited form, which is already `open`), the
            // declared style is preserved without changing the context.
            if declared_style == "abstract" && self.raw_context().as_ref() == "paragraph" {
                return "open".into();
            }
        }

        self.raw_context()
    }

    /// Returns the raw (uninterpreted) context for this block.
    ///
    /// A block’s context is also sometimes referred to as a name, such as an
    /// example block, a sidebar block, an admonition block, or a section.
    ///
    /// Every block has a context. The context is often implied by the syntax,
    /// but can be declared explicitly in certain cases. The context is what
    /// distinguishes one kind of block from another. You can think of the
    /// context as the block’s type.
    ///
    /// For that reason, the context is not defined as an enumeration, but
    /// rather as a string type that is optimized for the case where predefined
    /// constants are viable.
    ///
    /// A block's context can be replaced by a block style that matches a
    /// built-in context. That transformation is only performed by
    /// [`resolved_context()`], not this function.
    ///
    /// [`resolved_context()`]: Self::resolved_context
    fn raw_context(&self) -> CowStr<'src>;

    /// Returns the declared (uninterpreted) style for this block.
    ///
    /// Above some blocks, you may notice a name at the start of the block
    /// attribute list (e.g., `[source]` or `[verse]`). The first positional
    /// (unnamed) attribute in the block attribute list is used to declare the
    /// block style.
    ///
    /// The declared block style is the value the author supplies.
    ///
    /// That value is then interpreted and resolved. That interpretation is not
    /// performed by this function.
    fn declared_style<'a>(&'a self) -> Option<&'a str>
    where
        'src: 'a,
    {
        self.attrlist()
            .and_then(|attrlist| attrlist.nth_attribute(1))
            .and_then(|attr| attr.block_style())
    }

    /// Returns the resolved style for this block.
    ///
    /// A block's style is usually the value the author declared (see
    /// [`declared_style()`]), but a block can also acquire a style implicitly
    /// during parsing. For example, a section carrying the `bibliography` style
    /// implicitly adds that style to each of its top-level unordered lists, so
    /// such a list resolves to `bibliography` even though the author declared
    /// no style on the list itself. This is the crate's analog of
    /// Asciidoctor's `AbstractBlock#style`.
    ///
    /// A block with no declared style can also take one from a named `style`
    /// attribute (`[style=x]`). As in Asciidoctor, this has no effect on how
    /// the block is parsed (`[style=quote]` above a paragraph leaves it a
    /// paragraph), and it applies only to a paragraph (or literal paragraph),
    /// an unordered or description list, a thematic or page break, and a table
    /// of contents macro. Asciidoctor gives any other block a style of its own
    /// or none.
    ///
    /// This transformation _is_ performed by this function, so it may differ
    /// from [`declared_style()`]. The default implementation returns the
    /// declared style unchanged; block types that resolve an implicit style
    /// override it.
    ///
    /// [`declared_style()`]: Self::declared_style
    fn resolved_style<'a>(&'a self) -> Option<&'a str>
    where
        'src: 'a,
    {
        self.declared_style()
    }

    /// Returns the ID for this block, if present.
    ///
    /// You can assign an ID to a block using the shorthand syntax, the longhand
    /// syntax, or a legacy block anchor.
    ///
    /// In the shorthand syntax, you prefix the name with a hash (`#`) in the
    /// first position attribute:
    ///
    /// ```asciidoc
    /// [#goals]
    /// * Goal 1
    /// * Goal 2
    /// ```
    ///
    /// In the longhand syntax, you use a standard named attribute:
    ///
    /// ```asciidoc
    /// [id=goals]
    /// * Goal 1
    /// * Goal 2
    /// ```
    ///
    /// In the legacy block anchor syntax, you surround the name with double
    /// square brackets:
    ///
    /// ```asciidoc
    /// [[goals]]
    /// * Goal 1
    /// * Goal 2
    /// ```
    fn id<'a>(&'a self) -> Option<&'a str>
    where
        'src: 'a,
    {
        self.anchor()
            .map(|a| a.data())
            .or_else(|| self.attrlist().and_then(|attrlist| attrlist.id()))
    }

    /// Returns any role attributes that were found.
    ///
    /// You can assign one or more roles to blocks and most inline elements
    /// using the `role` attribute. The `role` attribute is a [named attribute].
    /// Even though the attribute name is singular, it may contain multiple
    /// (space-separated) roles. Roles may also be defined using a shorthand
    /// (dot-prefixed) syntax.
    ///
    /// A role:
    /// 1. adds additional semantics to an element
    /// 2. can be used to apply additional styling to a group of elements (e.g.,
    ///    via a CSS class selector)
    /// 3. may activate additional behavior if recognized by the converter
    ///
    /// **TIP:** The `role` attribute in AsciiDoc always get mapped to the
    /// `class` attribute in the HTML output. In other words, role names are
    /// synonymous with HTML class names, thus allowing output elements to be
    /// identified and styled in CSS using class selectors (e.g.,
    /// `sidebarblock.role1`).
    ///
    /// As in Asciidoctor, the roles of a formal `role` attribute come before
    /// shorthand roles from the same attribute list (`[.a,role=b]` gives `b`,
    /// `a`).
    ///
    /// [named attribute]: https://docs.asciidoctor.org/asciidoc/latest/attributes/positional-and-named-attributes/#named
    fn roles<'a>(&'a self) -> Vec<&'a str>
    where
        'src: 'a,
    {
        match self.attrlist() {
            Some(attrlist) => attrlist.block_roles(),
            None => vec![],
        }
    }

    /// Returns any option attributes that were found.
    ///
    /// The `options` attribute (often abbreviated as `opts`) is a versatile
    /// [named attribute] that can be assigned one or more values. It can be
    /// defined globally as document attribute as well as a block attribute on
    /// an individual block.
    ///
    /// There is no strict schema for options. Any options which are not
    /// recognized are ignored.
    ///
    /// You can assign one or more options to a block using the shorthand or
    /// formal syntax for the options attribute.
    ///
    /// # Shorthand options syntax for blocks
    ///
    /// To assign an option to a block, prefix the value with a percent sign
    /// (`%`) in an attribute list. The percent sign implicitly sets the
    /// `options` attribute.
    ///
    /// ## Example 1: Sidebar block with an option assigned using the shorthand dot
    ///
    /// ```asciidoc
    /// [%option]
    /// ****
    /// This is a sidebar with an option assigned to it, named option.
    /// ****
    /// ```
    ///
    /// You can assign multiple options to a block by prest
    /// fixing each value with
    /// a percent sign (`%`).
    ///
    /// ## Example 2: Sidebar with two options assigned using the shorthand dot
    /// ```asciidoc
    /// [%option1%option2]
    /// ****
    /// This is a sidebar with two options assigned to it, named option1 and option2.
    /// ****
    /// ```
    ///
    /// # Formal options syntax for blocks
    ///
    /// Explicitly set `options` or `opts`, followed by the equals sign (`=`),
    /// and then the value in an attribute list.
    ///
    /// ## Example 3. Sidebar block with an option assigned using the formal syntax
    /// ```asciidoc
    /// [opts=option]
    /// ****
    /// This is a sidebar with an option assigned to it, named option.
    /// ****
    /// ```
    ///
    /// Separate multiple option values with commas (`,`).
    ///
    /// ## Example 4. Sidebar with three options assigned using the formal syntax
    /// ```asciidoc
    /// [opts="option1,option2"]
    /// ****
    /// This is a sidebar with two options assigned to it, option1 and option2.
    /// ****
    /// ```
    ///
    /// [named attribute]: https://docs.asciidoctor.org/asciidoc/latest/attributes/positional-and-named-attributes/#named
    fn options<'a>(&'a self) -> Vec<&'a str>
    where
        'src: 'a,
    {
        match self.attrlist() {
            Some(attrlist) => attrlist.options(),
            None => vec![],
        }
    }

    /// Returns `true` if this block has the named option.
    ///
    /// See [`options()`] for a description of option syntax.
    ///
    /// [`options()`]: Self::options
    fn has_option(&self, name: &str) -> bool {
        self.attrlist()
            .is_some_and(|attrlist| attrlist.has_option(name))
    }

    /// Returns the source text for the title for this block, if present.
    fn title_source(&self) -> Option<Span<'src>>;

    /// Returns the rendered title for this block, if present.
    ///
    /// Like [`rendered_content`](Self::rendered_content), this is the output
    /// of the parser's inline renderer (HTML by default; see
    /// [`Parser::with_inline_renderer`](crate::Parser::with_inline_renderer)).
    fn title(&self) -> Option<&str>;

    /// Returns this block's title as the structured, read-only [`Content`]
    /// [`title`](Self::title) renders to a string, if the block has one.
    ///
    /// This is the structured counterpart of [`title`](Self::title) — the
    /// same blocks carry each — for a caller that wants the title's own
    /// inline tree (nesting, node kinds, per-node spans) rather than its
    /// rendered HTML. The default returns `None`; block types that carry a
    /// `.Title` decoration or a heading override it.
    fn title_content(&self) -> Option<&Content<'src>> {
        None
    }

    /// Returns the caption prefix for this block, if it has one.
    ///
    /// A *captionable* block (e.g. an example block or a table) that has a
    /// [title](Self::title) is given a caption: a label and an automatically
    /// incremented number that a converter prepends to the title (e.g.
    /// `"Example 1. "`, including the trailing separator and space). The prefix
    /// combines a label drawn from a document attribute (e.g.
    /// `example-caption`) with the block's [number](Self::number).
    ///
    /// The caption is absent when the block has no title, when its caption
    /// attribute has been unset, or when an explicitly empty caption was
    /// supplied. An explicit `caption` attribute overrides the prefix with a
    /// verbatim, unnumbered label. The default implementation returns `None`.
    fn caption(&self) -> Option<&str> {
        None
    }

    /// Returns the automatically assigned number for this block, if it has one.
    ///
    /// Captionable blocks are numbered, per context, in document order as they
    /// finish parsing (so a nested captioned block is numbered before its
    /// container). The number is the bare counter value that appears in the
    /// block's [caption](Self::caption) prefix. It is absent when the block is
    /// not captioned, or when its caption comes from an explicit (unnumbered)
    /// `caption` attribute. The default implementation returns `None`.
    fn number(&self) -> Option<usize> {
        None
    }

    /// Returns the anchor for this block, if present.
    fn anchor(&self) -> Option<Span<'src>>;

    /// Returns the reference text for this block's anchor, if present.
    fn anchor_reftext(&self) -> Option<Span<'src>>;

    /// Returns the attribute list for this block, if present.
    fn attrlist(&self) -> Option<&Attrlist<'src>>;

    /// Returns the default substitution group that is applied unless you
    /// customize the substitutions for a particular element.
    fn substitution_group(&self) -> SubstitutionGroup {
        SubstitutionGroup::Normal
    }
}

// Compile-time check that `IsBlock` stays dyn-compatible: this fails to build
// if a generic method or a `Self`-typed supertrait (such as `PartialEq`) is
// added to the trait.
const _: Option<&dyn IsBlock<'static>> = None;

pub(crate) mod sealed {
    /// Seals [`IsBlock`](super::IsBlock): it is nameable only inside this
    /// crate, so no other crate can implement it (or `IsBlock`).
    ///
    /// It deliberately carries no methods: a supertrait's methods are
    /// callable through a generic `T: IsBlock` bound from any crate, even
    /// where the supertrait itself cannot be named. The crate-internal
    /// mutable accessors used by in-place passes are inherent `pub(crate)`
    /// methods on [`Block`](crate::blocks::Block) instead, and none of them
    /// is reachable from outside the crate:
    ///
    /// ```compile_fail
    /// use asciidoc_parser::blocks::IsBlock;
    ///
    /// fn reverse_children<'src, B: IsBlock<'src>>(block: &mut B) {
    ///     block.child_blocks_mut().reverse();
    /// }
    /// ```
    ///
    /// ```compile_fail
    /// use asciidoc_parser::blocks::IsBlock;
    ///
    /// fn has_content<'src, B: IsBlock<'src>>(block: &mut B) -> bool {
    ///     block.content_mut().is_some()
    /// }
    /// ```
    ///
    /// ```compile_fail
    /// use asciidoc_parser::blocks::Block;
    ///
    /// fn reverse_children(block: &mut Block<'_>) {
    ///     block.child_blocks_mut().reverse();
    /// }
    /// ```
    ///
    /// ```compile_fail
    /// use asciidoc_parser::blocks::Block;
    ///
    /// fn has_content(block: &mut Block<'_>) -> bool {
    ///     block.content_mut().is_some()
    /// }
    /// ```
    pub trait Sealed<'src> {}
}

/// The content model of a block determines what kind of content the block can
/// have (if any) and how that content is processed.
///
/// This enum is `non_exhaustive`: a host matching on it needs a catch-all arm.
#[derive(Clone, Copy, Eq, Hash, PartialEq)]
#[non_exhaustive]
pub enum ContentModel {
    /// A block that may only contain other blocks (e.g., a section)
    Compound,

    /// A block that's treated as contiguous lines of paragraph text (and
    /// subject to normal substitutions) (e.g., a paragraph block)
    Simple,

    /// A block that holds verbatim text (displayed "as is") (and subject to
    /// verbatim substitutions) (e.g., a listing block)
    Verbatim,

    /// A block that holds unprocessed content passed directly through to the
    /// output with no substitutions applied (e.g., a passthrough block)
    Raw,

    /// A block that has no content (e.g., an image block).
    Empty,

    /// A special content model reserved for tables that enforces a fixed
    /// structure.
    Table,
}

impl std::fmt::Debug for ContentModel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ContentModel::Compound => write!(f, "ContentModel::Compound"),
            ContentModel::Simple => write!(f, "ContentModel::Simple"),
            ContentModel::Verbatim => write!(f, "ContentModel::Verbatim"),
            ContentModel::Raw => write!(f, "ContentModel::Raw"),
            ContentModel::Empty => write!(f, "ContentModel::Empty"),
            ContentModel::Table => write!(f, "ContentModel::Table"),
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    mod content_model {
        mod impl_debug {
            use crate::blocks::ContentModel;

            #[test]
            fn compound() {
                let content_model = ContentModel::Compound;
                let debug_output = format!("{:?}", content_model);
                assert_eq!(debug_output, "ContentModel::Compound");
            }

            #[test]
            fn simple() {
                let content_model = ContentModel::Simple;
                let debug_output = format!("{:?}", content_model);
                assert_eq!(debug_output, "ContentModel::Simple");
            }

            #[test]
            fn verbatim() {
                let content_model = ContentModel::Verbatim;
                let debug_output = format!("{:?}", content_model);
                assert_eq!(debug_output, "ContentModel::Verbatim");
            }

            #[test]
            fn raw() {
                let content_model = ContentModel::Raw;
                let debug_output = format!("{:?}", content_model);
                assert_eq!(debug_output, "ContentModel::Raw");
            }

            #[test]
            fn empty() {
                let content_model = ContentModel::Empty;
                let debug_output = format!("{:?}", content_model);
                assert_eq!(debug_output, "ContentModel::Empty");
            }

            #[test]
            fn table() {
                let content_model = ContentModel::Table;
                let debug_output = format!("{:?}", content_model);
                assert_eq!(debug_output, "ContentModel::Table");
            }
        }
    }
}
