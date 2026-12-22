//! A search API for locating blocks within a parsed document.
//!
//! The public entry point is the [`FindBlocks`] trait; see its documentation
//! for an overview and examples.

use std::{borrow::Cow, slice::Iter};

use crate::{
    Document,
    blocks::{Block, IsBlock, TableCellContent},
};

/// A search over a [`Document`] or a [`Block`] for its descendant blocks.
///
/// This is the Rust-native counterpart to Asciidoctor's [block-finding API].
/// Where Asciidoctor exposes `find_by(selector = {}, &block_filter)`, this
/// trait leans on Rust's iterator patterns: [`descendant_blocks`] is a plain
/// [`Iterator`] you compose with the standard combinators, [`find_blocks`]
/// takes a declarative [`BlockSelector`], and [`traverse_blocks`] gives
/// per-block control over the walk (including subtree pruning) via the
/// [`Descend`] enum.
///
/// The trait is implemented for [`Document`] and [`Block`] and is sealed (it
/// cannot be implemented for other types); bring it into scope to call its
/// methods. All of the returned iterators yield `&Block` in document order and
/// never yield the receiver itself.
///
/// # Traversal model
///
/// The walk is depth-first and yields blocks in **document order**. It reaches
/// every block reachable through the tree, including the children of
/// Markdown-style blockquotes (whose children borrow the block's own owned
/// source rather than the document source). AsciiDoc table cells are separate
/// nested documents and are **not** entered by default; opt in with
/// [`BlockSelector::traverse_documents`] (the analog of Asciidoctor's
/// `traverse_documents` selector key).
///
/// # Differences from Asciidoctor
///
/// * **The receiver is never yielded.** These iterators visit descendants only.
///   (Asciidoctor includes the receiver as a candidate.) A [`Document`] is not
///   a [`Block`], so "descendants only" is the one rule that reads the same on
///   both receivers. To include a starting block, chain it yourself:
///   `std::iter::once(block).chain(block.descendant_blocks())`.
/// * **`traverse_documents` is off by default** (as in Asciidoctor).
///
/// # Lifetimes
///
/// The iterators this trait returns yield `&'a Block<'a>`: the source lifetime
/// of each yielded block is the lifetime of the borrow of the receiver, not the
/// receiver's own source lifetime. That is not an oversight. Some blocks keep
/// their children in source the block itself owns rather than in the document
/// source — the children of a Markdown-style blockquote, and the blocks of an
/// AsciiDoc table cell — so a block reached by a walk can borrow source that
/// lives only as long as its parent does. The one lifetime that every block
/// reachable from the receiver outlives is the borrow of the receiver.
///
/// To keep the source lifetime across a traversal step, go through the
/// inherent `child_blocks()` of a block type whose children always borrow its
/// own source (e.g. [`SectionBlock::child_blocks`], which returns
/// [`ChildBlocks<'_, 'src>`](ChildBlocks)).
///
/// # Examples
///
/// ```
/// use asciidoc_parser::{
///     Parser,
///     blocks::{Block, BlockSelector, Descend, FindBlocks, IsBlock},
/// };
///
/// let doc =
///     Parser::default().parse("= Title\n\n== First\n\n[source,rust]\n----\nfn main() {}\n----\n");
///
/// // The Rust-native core: a plain iterator you compose with std combinators.
/// let sections = doc
///     .descendant_blocks()
///     .filter(|b| matches!(b, Block::Section(_)))
///     .count();
/// assert_eq!(sections, 1);
///
/// // A declarative selector, like `find_by(context: :listing, style: 'source')`.
/// let listings: Vec<_> = doc
///     .find_blocks(&BlockSelector::new().context("listing").style("source"))
///     .collect();
/// assert_eq!(listings.len(), 1);
///
/// // Per-block traversal control, like the Asciidoctor block filter. Collect
/// // only top-level sidebars: include each sidebar but do not descend into it,
/// // and reject everything else (so nested sidebars are not reported).
/// let top_sidebars: Vec<_> = doc
///     .traverse_blocks(|b| {
///         if b.resolved_context().as_ref() == "sidebar" {
///             Descend::Prune
///         } else {
///             Descend::Reject
///         }
///     })
///     .collect();
/// assert!(top_sidebars.is_empty());
/// ```
///
/// [block-finding API]: https://docs.asciidoctor.org/asciidoctor/latest/api/find-blocks/
/// [`SectionBlock::child_blocks`]: crate::blocks::SectionBlock::child_blocks
/// [`descendant_blocks`]: Self::descendant_blocks
/// [`find_blocks`]: Self::find_blocks
/// [`traverse_blocks`]: Self::traverse_blocks
pub trait FindBlocks<'a>: sealed::Sealed<'a> {
    /// Returns a document-order iterator over this node's **direct** child
    /// blocks (one level deep; it does not recurse).
    ///
    /// This is the complete direct-children accessor: it reaches the children
    /// of a Markdown-style blockquote, which borrow the block's own owned
    /// source. AsciiDoc table cells are separate nested documents and are not
    /// entered here; use [`find_blocks`] with
    /// [`BlockSelector::traverse_documents`] to reach them.
    ///
    /// For the full subtree rather than the immediate children, use
    /// [`descendant_blocks`].
    ///
    /// [`find_blocks`]: Self::find_blocks
    /// [`descendant_blocks`]: Self::descendant_blocks
    fn child_blocks(&'a self) -> ChildBlocks<'a, 'a> {
        self.direct_children()
    }

    /// Returns a depth-first, document-order iterator over every descendant
    /// block.
    ///
    /// This is the equivalent of Asciidoctor's `find_by` with no arguments.
    /// Because it is an ordinary [`Iterator`], the idiomatic way to search is
    /// to compose it with the standard combinators (`filter`, `find`,
    /// `map`, …).
    ///
    /// AsciiDoc table cells are not entered; use [`find_blocks`] with
    /// [`BlockSelector::traverse_documents`] to include them.
    ///
    /// [`find_blocks`]: Self::find_blocks
    fn descendant_blocks(&'a self) -> Descendants<'a> {
        Descendants {
            stack: vec![self.seed_children(false)],
            traverse_documents: false,
        }
    }

    /// Returns an iterator over the descendant blocks that match `selector`.
    ///
    /// This mirrors Asciidoctor's `find_by(selector)`: a block is yielded when
    /// it matches every field the selector sets (see [`BlockSelector`]).
    /// Traversal still descends through non-matching blocks, so matches at
    /// any depth are found.
    fn find_blocks(&'a self, selector: &BlockSelector<'a>) -> FindBlocksIter<'a> {
        FindBlocksIter {
            inner: Descendants {
                stack: vec![self.seed_children(selector.traverse_documents)],
                traverse_documents: selector.traverse_documents,
            },
            selector: selector.clone(),
        }
    }

    /// Returns the first descendant block whose [id](IsBlock::id) equals `id`,
    /// if any.
    ///
    /// Block ids are unique within a document, so at most one block can match.
    /// This is the equivalent of Asciidoctor's `find_by(id: '…').first`.
    fn find_block_by_id(&'a self, id: &str) -> Option<&'a Block<'a>> {
        self.descendant_blocks()
            .find(|block| block.id() == Some(id))
    }

    /// Returns an iterator that walks the descendant blocks under the control
    /// of `control`, which is called once per block, in document order, to
    /// decide whether the block is yielded and whether its children are
    /// visited.
    ///
    /// This is the equivalent of Asciidoctor's `find_by` block filter; the
    /// [`Descend`] return value plays the role of the filter's `:accept` /
    /// `:skip` / `:reject` / `:prune` symbols and is the mechanism for pruning
    /// whole subtrees. AsciiDoc table cells are not entered.
    fn traverse_blocks<F>(&'a self, control: F) -> TraverseBlocks<'a, F>
    where
        F: FnMut(&Block<'a>) -> Descend,
    {
        TraverseBlocks {
            stack: vec![self.seed_children(false)],
            control,
        }
    }
}

impl<'a> FindBlocks<'a> for Document {}
impl<'a> FindBlocks<'a> for Block<'a> {}

mod sealed {
    use super::{ChildBlocks, ChildBlocksInner, children_of, direct_children_of};
    use crate::Document;

    /// Seals [`FindBlocks`](super::FindBlocks) and supplies the traversal
    /// seeds: the receiver's direct child blocks.
    pub trait Sealed<'a> {
        /// The receiver's direct child blocks, as [`FindBlocks::child_blocks`]
        /// reports them (AsciiDoc table cells are not entered).
        ///
        /// [`FindBlocks::child_blocks`]: super::FindBlocks::child_blocks
        fn direct_children(&'a self) -> ChildBlocks<'a, 'a>;

        /// The first traversal frame of a walk from the receiver.
        fn seed_children(&'a self, traverse_documents: bool) -> ChildBlocksInner<'a>;
    }

    impl<'a> Sealed<'a> for Document {
        fn direct_children(&'a self) -> ChildBlocks<'a, 'a> {
            ChildBlocks::from_slice(self.top_level_blocks())
        }

        fn seed_children(&'a self, _traverse_documents: bool) -> ChildBlocksInner<'a> {
            // A document's direct children are never table cells, so the flag
            // does not affect the seed; any tables among the children are
            // expanded with the flag during the walk itself.
            ChildBlocksInner::Slice(self.direct_children().0)
        }
    }

    impl<'a> Sealed<'a> for super::Block<'a> {
        fn direct_children(&'a self) -> ChildBlocks<'a, 'a> {
            direct_children_of(self)
        }

        fn seed_children(&'a self, traverse_documents: bool) -> ChildBlocksInner<'a> {
            children_of(self, traverse_documents)
        }
    }
}

/// A declarative selector for [`FindBlocks::find_blocks`], mirroring the
/// selector hash of Asciidoctor's `find_by`.
///
/// Build one with [`new`](Self::new) and the builder methods. A field that is
/// left unset matches any block; when several fields are set they are combined
/// with logical AND.
///
/// | Method | Matches against |
/// |---|---|
/// | [`context`](Self::context) | [`IsBlock::resolved_context`] |
/// | [`style`](Self::style) | [`IsBlock::resolved_style`] (see below) |
/// | [`id`](Self::id) | [`IsBlock::id`] |
/// | [`role`](Self::role) | membership in [`IsBlock::roles`] |
///
/// [`style`](Self::style) matches [`resolved_style`](IsBlock::resolved_style),
/// which tracks Asciidoctor's `style` — including a style declared in shorthand
/// form (e.g. an admonition written `NOTE:` matches `style("NOTE")`) and a
/// style acquired implicitly during parsing (e.g. a list that inherited
/// `bibliography` from its section matches `style("bibliography")`). The one
/// divergence: a style that masquerades as a built-in context (e.g.
/// `[example]`, `[sidebar]`) is promoted to the block's context, so match those
/// with [`context`](Self::context) rather than `style`.
///
/// ```
/// use asciidoc_parser::{
///     Parser,
///     blocks::{BlockSelector, FindBlocks},
/// };
///
/// let doc = Parser::default().parse("[#intro]\nHello.\n");
/// let block = doc.find_blocks(&BlockSelector::new().id("intro")).next();
/// assert!(block.is_some());
/// ```
#[derive(Clone, Debug, Default)]
pub struct BlockSelector<'a> {
    context: Option<Cow<'a, str>>,
    style: Option<Cow<'a, str>>,
    id: Option<Cow<'a, str>>,
    role: Option<Cow<'a, str>>,
    traverse_documents: bool,
}

impl<'a> BlockSelector<'a> {
    /// Creates a selector that matches every block.
    pub fn new() -> Self {
        Self::default()
    }

    /// Restricts the match to blocks whose
    /// [resolved context](IsBlock::resolved_context) equals `context` (e.g.
    /// `"listing"`, `"section"`, `"sidebar"`).
    pub fn context(mut self, context: impl Into<Cow<'a, str>>) -> Self {
        self.context = Some(context.into());
        self
    }

    /// Restricts the match to blocks whose
    /// [resolved style](IsBlock::resolved_style) equals `style` (e.g.
    /// `"source"`, `"verse"`, `"NOTE"`, `"bibliography"`). Matching the
    /// resolved style (rather than the declared one) mirrors Asciidoctor's
    /// `find_by(style: …)`, so a list that acquired the `bibliography` style
    /// implicitly from its section is matched by `style("bibliography")`.
    pub fn style(mut self, style: impl Into<Cow<'a, str>>) -> Self {
        self.style = Some(style.into());
        self
    }

    /// Restricts the match to the block whose [id](IsBlock::id) equals `id`.
    pub fn id(mut self, id: impl Into<Cow<'a, str>>) -> Self {
        self.id = Some(id.into());
        self
    }

    /// Restricts the match to blocks that carry `role` among their
    /// [roles](IsBlock::roles).
    pub fn role(mut self, role: impl Into<Cow<'a, str>>) -> Self {
        self.role = Some(role.into());
        self
    }

    /// Sets whether the traversal descends into AsciiDoc table cells (nested
    /// documents). Off by default.
    pub fn traverse_documents(mut self, traverse_documents: bool) -> Self {
        self.traverse_documents = traverse_documents;
        self
    }

    /// Returns `true` if `block` satisfies every field this selector sets.
    ///
    /// This does not consider [`traverse_documents`](Self::traverse_documents),
    /// which governs traversal rather than whether an individual block matches.
    pub fn matches(&self, block: &Block<'_>) -> bool {
        if let Some(context) = &self.context
            && block.resolved_context().as_ref() != context.as_ref()
        {
            return false;
        }

        if let Some(style) = &self.style
            && block.resolved_style() != Some(style.as_ref())
        {
            return false;
        }

        if let Some(id) = &self.id
            && block.id() != Some(id.as_ref())
        {
            return false;
        }

        if let Some(role) = &self.role
            && !block.roles().iter().any(|r| *r == role.as_ref())
        {
            return false;
        }

        true
    }
}

/// The disposition of a block during a [`traverse_blocks`] walk: whether the
/// block is included in the results and whether its children are visited.
///
/// The variants correspond one-to-one with the return values of Asciidoctor's
/// `find_by` block filter.
///
/// [`traverse_blocks`]: FindBlocks::traverse_blocks
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Descend {
    /// Include this block and descend into its children. (Asciidoctor `:accept`
    /// / `true`.)
    Accept,

    /// Omit this block but still descend into its children. (Asciidoctor
    /// `:skip` / `false`.)
    Skip,

    /// Omit this block and skip its children. (Asciidoctor `:reject`.)
    Reject,

    /// Include this block but skip its children. (Asciidoctor `:prune`.)
    Prune,
}

/// A depth-first, document-order iterator over descendant blocks, returned by
/// [`FindBlocks::descendant_blocks`].
pub struct Descendants<'a> {
    stack: Vec<ChildBlocksInner<'a>>,
    traverse_documents: bool,
}

impl<'a> Iterator for Descendants<'a> {
    type Item = &'a Block<'a>;

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            match self.stack.last_mut()?.next() {
                None => {
                    self.stack.pop();
                }
                Some(block) => {
                    self.stack.push(children_of(block, self.traverse_documents));
                    return Some(block);
                }
            }
        }
    }
}

/// An iterator over the descendant blocks matching a [`BlockSelector`],
/// returned by [`FindBlocks::find_blocks`].
pub struct FindBlocksIter<'a> {
    inner: Descendants<'a>,
    selector: BlockSelector<'a>,
}

impl<'a> Iterator for FindBlocksIter<'a> {
    type Item = &'a Block<'a>;

    fn next(&mut self) -> Option<Self::Item> {
        self.inner
            .by_ref()
            .find(|block| self.selector.matches(block))
    }
}

/// An iterator that walks descendant blocks under the control of a closure,
/// returned by [`FindBlocks::traverse_blocks`].
pub struct TraverseBlocks<'a, F> {
    stack: Vec<ChildBlocksInner<'a>>,
    control: F,
}

impl<'a, F> Iterator for TraverseBlocks<'a, F>
where
    F: FnMut(&Block<'a>) -> Descend,
{
    type Item = &'a Block<'a>;

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            let block = match self.stack.last_mut()?.next() {
                None => {
                    self.stack.pop();
                    continue;
                }
                Some(block) => block,
            };

            match (self.control)(block) {
                Descend::Accept => {
                    self.stack.push(children_of(block, false));
                    return Some(block);
                }
                Descend::Skip => {
                    self.stack.push(children_of(block, false));
                }
                Descend::Prune => return Some(block),
                Descend::Reject => {}
            }
        }
    }
}

/// A document-order iterator over the direct child blocks of a single node.
///
/// This is the return type of [`FindBlocks::child_blocks`] and of each block
/// type's inherent `child_blocks()` accessor. It yields `&'a Block<'src>` for
/// the receiver's immediate children only (it does not recurse — use
/// [`FindBlocks::descendant_blocks`] for the full subtree). Unlike a raw
/// structural walk, it reaches the children of a Markdown-style blockquote
/// (which borrow the block's own owned source); AsciiDoc table cells are
/// separate nested documents and are not entered.
///
/// The two lifetimes keep the borrow of the parent (`'a`) apart from the
/// lifetime of the source the children borrow (`'src`), so data the children
/// hand out with the source lifetime (such as [`HasSpan::span`]) can outlive
/// the borrow of the parent. The inherent `child_blocks()` of a block whose
/// children borrow the document source (e.g. [`SectionBlock::child_blocks`])
/// returns `ChildBlocks<'_, 'src>`:
///
/// ```
/// use asciidoc_parser::{HasSpan, Span, blocks::SectionBlock};
///
/// fn first_child_span<'src>(section: &SectionBlock<'src>) -> Option<Span<'src>> {
///     section.child_blocks().next().map(|child| child.span())
/// }
/// ```
///
/// Where the children may instead borrow source the parent owns — a
/// [`QuoteBlock`] (Markdown-style blockquote), or any [`Block`] or [`Document`]
/// reached through [`FindBlocks`] — the two lifetimes coincide and the item is
/// `&'a Block<'a>`; see [`FindBlocks`] for why.
///
/// The concrete container behind this iterator is deliberately hidden so it can
/// change without breaking callers.
///
/// [`SectionBlock::child_blocks`]: crate::blocks::SectionBlock::child_blocks
/// [`QuoteBlock`]: crate::blocks::QuoteBlock
/// [`HasSpan::span`]: crate::HasSpan::span
pub struct ChildBlocks<'a, 'src>(Iter<'a, Block<'src>>);

impl<'a, 'src> ChildBlocks<'a, 'src> {
    /// Builds a child-block iterator over a contiguous slice of blocks.
    pub(crate) fn from_slice(blocks: &'a [Block<'src>]) -> Self {
        ChildBlocks(blocks.iter())
    }

    /// Builds an empty child-block iterator, for block types that never have
    /// children.
    pub(crate) fn empty() -> Self {
        ChildBlocks(Iter::default())
    }

    /// Returns the blocks not yet yielded as a slice.
    pub(crate) fn as_slice(&self) -> &'a [Block<'src>] {
        self.0.as_slice()
    }
}

impl std::fmt::Debug for ChildBlocks<'_, '_> {
    /// Formats the iterator opaquely: the container behind it is deliberately
    /// hidden, so only the type name is shown.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ChildBlocks").finish_non_exhaustive()
    }
}

impl<'a, 'src> Iterator for ChildBlocks<'a, 'src> {
    type Item = &'a Block<'src>;

    fn next(&mut self) -> Option<Self::Item> {
        self.0.next()
    }
}

/// An iterator over the direct child blocks of a single node.
///
/// This is the traversal frame the depth-first walkers push and pop. It is not
/// part of the public API surface: it appears only in the signature of the
/// sealed `Sealed` trait (hence `pub` to satisfy the privacy lint), and the
/// enclosing `find` module is private, so it cannot be named from outside this
/// crate.
#[doc(hidden)]
pub enum ChildBlocksInner<'a> {
    /// Children stored contiguously in a slice (the common case).
    Slice(Iter<'a, Block<'a>>),

    /// Children gathered across a table's AsciiDoc cells, boxed because the
    /// flattened iterator type cannot be named. Allocated only when actually
    /// descending into a table with `traverse_documents` enabled.
    Boxed(Box<dyn Iterator<Item = &'a Block<'a>> + 'a>),
}

impl<'a> Iterator for ChildBlocksInner<'a> {
    type Item = &'a Block<'a>;

    fn next(&mut self) -> Option<Self::Item> {
        match self {
            ChildBlocksInner::Slice(iter) => iter.next(),
            ChildBlocksInner::Boxed(iter) => iter.next(),
        }
    }
}

/// Returns the direct child blocks of `block`, in document order, as
/// [`FindBlocks::child_blocks`] reports them.
///
/// Every block type defers to its inherent `child_blocks()` accessor, which
/// already handles the Markdown-blockquote case (whose children borrow the
/// block's own owned source and are read through [`QuoteBlock::blocks`]). A
/// table reports no children here; its AsciiDoc cells are reached only by
/// [`children_of`] with `traverse_documents` set.
///
/// [`QuoteBlock::blocks`]: crate::blocks::QuoteBlock::blocks
fn direct_children_of<'a>(block: &'a Block<'a>) -> ChildBlocks<'a, 'a> {
    match block {
        Block::Quote(quote) => quote.child_blocks(),
        Block::Admonition(admonition) => admonition.child_blocks(),
        Block::Section(section) => section.child_blocks(),
        Block::List(list) => list.child_blocks(),
        Block::ListItem(list_item) => list_item.child_blocks(),
        Block::Preamble(preamble) => preamble.child_blocks(),
        Block::CompoundDelimited(compound) => compound.child_blocks(),

        Block::Table(_)
        | Block::Simple(_)
        | Block::Media(_)
        | Block::RawDelimited(_)
        | Block::Break(_)
        | Block::Toc(_)
        | Block::DocumentAttribute(_) => ChildBlocks::empty(),
    }
}

/// Returns the traversal frame for the direct child blocks of `block`.
///
/// This is [`direct_children_of`] plus the one kind of child that depends on
/// `traverse_documents`: an AsciiDoc table cell is a nested document, and its
/// blocks are reached only when `traverse_documents` is set. A table's own
/// inherent [`child_blocks`](crate::blocks::TableBlock::child_blocks) reports
/// no children, so the cell walk lives here.
fn children_of<'a>(block: &'a Block<'a>, traverse_documents: bool) -> ChildBlocksInner<'a> {
    if traverse_documents && let Block::Table(table) = block {
        let blocks = table
            .header_row()
            .into_iter()
            .chain(table.body_rows().iter())
            .chain(table.footer_row())
            .flat_map(|row| row.cells().iter())
            .filter_map(|cell| match cell.content() {
                TableCellContent::AsciiDoc(cell) => Some(cell.blocks().iter()),
                TableCellContent::Simple(_) => None,
            })
            .flatten();

        return ChildBlocksInner::Boxed(Box::new(blocks));
    }

    ChildBlocksInner::Slice(direct_children_of(block).0)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::panic)]
    #![allow(clippy::unwrap_used)]

    use crate::{
        blocks::{Block, BlockSelector, Descend, FindBlocks, IsBlock},
        tests::prelude::*,
    };

    /// Collects the resolved context of every descendant block, in order.
    fn contexts<'a, T: FindBlocks<'a>>(node: &'a T) -> Vec<String> {
        node.descendant_blocks()
            .map(|b| b.resolved_context().as_ref().to_string())
            .collect()
    }

    #[test]
    fn empty_document_has_no_descendants() {
        let doc = Parser::default().parse("");
        assert_eq!(doc.descendant_blocks().count(), 0);
        assert!(doc.find_block_by_id("anything").is_none());
    }

    #[test]
    fn document_order_and_nesting() {
        // A section containing a list (which owns its items) and a source
        // listing. The walk should yield each in document order, descending
        // into the section and the list.
        let doc = Parser::default()
            .parse("== Section\n\n* one\n* two\n\n[source,rust]\n----\nfn main() {}\n----\n");

        let contexts = contexts(&doc);

        // Section, then the list, then each item and the paragraph it holds,
        // then the listing.
        assert_eq!(
            contexts,
            vec![
                "section",
                "list",
                "list_item",
                "paragraph",
                "list_item",
                "paragraph",
                "listing"
            ]
        );
    }

    #[test]
    fn descendant_blocks_compose_with_std_combinators() {
        let doc = Parser::default().parse("== A\n\ntext\n\n== B\n\ntext\n");

        let sections = doc
            .descendant_blocks()
            .filter(|b| matches!(b, Block::Section(_)))
            .count();

        assert_eq!(sections, 2);
    }

    #[test]
    fn find_blocks_by_context_and_style() {
        let doc = Parser::default()
            .parse("[source,rust]\n----\nfn main() {}\n----\n\n----\nplain listing\n----\n");

        // Both are listings.
        assert_eq!(
            doc.find_blocks(&BlockSelector::new().context("listing"))
                .count(),
            2
        );

        // Only one is a source listing.
        let sources: Vec<_> = doc
            .find_blocks(&BlockSelector::new().context("listing").style("source"))
            .collect();
        assert_eq!(sources.len(), 1);
        assert_eq!(sources.first().unwrap().declared_style(), Some("source"));
    }

    #[test]
    fn find_blocks_by_context_excludes_non_matching() {
        // The paragraph is visited but excluded by the context filter, leaving
        // only the listing.
        let doc = Parser::default().parse("A paragraph.\n\n----\na listing\n----\n");

        let listings: Vec<_> = doc
            .find_blocks(&BlockSelector::new().context("listing"))
            .collect();

        assert_eq!(listings.len(), 1);
        assert_eq!(
            listings.first().unwrap().resolved_context().as_ref(),
            "listing"
        );
    }

    #[test]
    fn find_blocks_by_id_selector() {
        // Exercises the `id` selector field; the walk visits the non-matching
        // "World." paragraph as well as the matching block.
        let doc = Parser::default().parse("[#intro]\nHello.\n\nWorld.\n");

        let matched: Vec<_> = doc.find_blocks(&BlockSelector::new().id("intro")).collect();

        assert_eq!(matched.len(), 1);
        assert_eq!(matched.first().unwrap().id(), Some("intro"));
    }

    #[test]
    fn find_blocks_by_role() {
        let doc = Parser::default().parse("[.important]\nAttention.\n\nOrdinary.\n");

        let matched: Vec<_> = doc
            .find_blocks(&BlockSelector::new().role("important"))
            .collect();

        assert_eq!(matched.len(), 1);
        assert!(matched.first().unwrap().roles().contains(&"important"));
    }

    #[test]
    fn find_blocks_by_each_role_of_a_tab_separated_role_value() {
        // A tab separates roles in a formal `role=` value, as Asciidoctor's
        // `roles` (Ruby's `String#split`) and a browser reading the `class`
        // both treat it (#1496), so each role finds the block on its own.
        let doc = Parser::default().parse("[role=\"a\tb\"]\npara\n\nOrdinary.\n");

        let block = doc.child_blocks().next().unwrap();
        assert_eq!(block.roles(), vec!["a", "b"]);

        for role in ["a", "b"] {
            let matched: Vec<_> = doc.find_blocks(&BlockSelector::new().role(role)).collect();
            assert_eq!(matched.len(), 1, "role {role:?} should find the block");
        }
    }

    #[test]
    fn find_block_by_id_hit_and_miss() {
        let doc = Parser::default().parse("[#intro]\nHello.\n\nWorld.\n");

        let intro = doc.find_block_by_id("intro").unwrap();
        assert_eq!(intro.id(), Some("intro"));
        assert!(doc.find_block_by_id("missing").is_none());
    }

    #[test]
    fn traverse_blocks_accept_yields_everything() {
        let doc = Parser::default().parse("== S\n\n* one\n* two\n");

        let all: Vec<_> = doc.traverse_blocks(|_| Descend::Accept).collect();
        let plain: Vec<_> = doc.descendant_blocks().collect();

        assert_eq!(all, plain);
    }

    #[test]
    fn traverse_blocks_prune_stops_at_matched_subtree() {
        // A sidebar nested inside a sidebar, followed by a top-level paragraph.
        // Prune on the outer sidebar collects it but does not descend (so the
        // inner sidebar is not reported); the trailing paragraph is rejected.
        let doc = Parser::default()
            .parse("****\nOuter.\n\n[.inner]\n*****\nInner.\n*****\n****\n\nAfter.\n");

        let sidebars: Vec<_> = doc
            .traverse_blocks(|b| {
                if b.resolved_context().as_ref() == "sidebar" {
                    Descend::Prune
                } else {
                    Descend::Reject
                }
            })
            .collect();

        // Only the outer sidebar: the inner sidebar is behind the prune, and
        // the trailing paragraph is rejected.
        assert_eq!(sidebars.len(), 1);
    }

    #[test]
    fn traverse_blocks_reject_excludes_block_and_children() {
        // The counterpart to the skip case: rejecting the sidebar excludes it
        // *and* the paragraph inside it, while the top-level sibling paragraph
        // is still accepted.
        let doc = Parser::default().parse("****\nInside.\n****\n\nOutside.\n");

        let contexts: Vec<_> = doc
            .traverse_blocks(|b| {
                if b.resolved_context().as_ref() == "sidebar" {
                    Descend::Reject
                } else {
                    Descend::Accept
                }
            })
            .map(|b| b.resolved_context().as_ref().to_string())
            .collect();

        assert_eq!(contexts, vec!["paragraph"]);
    }

    #[test]
    fn traverse_blocks_skip_excludes_block_but_visits_children() {
        let doc = Parser::default().parse("****\nInside sidebar.\n****\n");

        // Skip the sidebar itself but descend into it: we should see the inner
        // paragraph but not the sidebar.
        let contexts: Vec<_> = doc
            .traverse_blocks(|b| {
                if b.resolved_context().as_ref() == "sidebar" {
                    Descend::Skip
                } else {
                    Descend::Accept
                }
            })
            .map(|b| b.resolved_context().as_ref().to_string())
            .collect();

        assert_eq!(contexts, vec!["paragraph"]);
    }

    #[test]
    fn markdown_quote_children_are_reached() {
        // Regression: a Markdown-style blockquote's children borrow the block's
        // own owned source rather than the document source, but the search API
        // must still reach them (via `QuoteBlock::blocks()`).
        let doc = Parser::default().parse("> A quoted paragraph.\n");

        let contexts = contexts(&doc);
        assert_eq!(contexts, vec!["quote", "paragraph"]);
    }

    #[test]
    fn table_cells_require_traverse_documents() {
        // An AsciiDoc (`a|`) cell whose content is its own nested document.
        let doc = Parser::default().parse("|===\na| Cell _text_.\n|===\n");

        // By default the walk stops at the table.
        assert_eq!(doc.find_blocks(&BlockSelector::new()).count(), 1);
        assert_eq!(
            doc.find_blocks(&BlockSelector::new().context("table"))
                .count(),
            1
        );

        // Opting in reaches the paragraph inside the cell.
        assert_eq!(
            doc.find_blocks(&BlockSelector::new().traverse_documents(true))
                .count(),
            2
        );
    }

    #[test]
    fn traverse_documents_skips_non_asciidoc_cells() {
        // One plain cell and one AsciiDoc (`a|`) cell. With
        // `traverse_documents` the plain cell contributes no blocks
        // (its content is inline), while the AsciiDoc cell contributes
        // its paragraph.
        let doc = Parser::default().parse("|===\n| plain\na| AsciiDoc _text_.\n|===\n");

        let deep = doc
            .find_blocks(&BlockSelector::new().traverse_documents(true))
            .count();

        // The table plus the one paragraph from the AsciiDoc cell.
        assert_eq!(deep, 2);
    }

    #[test]
    fn find_blocks_on_a_block_searches_its_subtree() {
        // The API is available on `Block`, not only `Document`.
        let doc = Parser::default().parse("== Section\n\n* one\n* two\n");

        let section = doc
            .descendant_blocks()
            .find(|b| matches!(b, Block::Section(_)))
            .unwrap();

        // The section's own descendants: the list, and each item with the
        // paragraph it holds.
        assert_eq!(
            contexts(section),
            vec!["list", "list_item", "paragraph", "list_item", "paragraph"]
        );
    }

    #[test]
    fn child_blocks_yields_direct_children_only() {
        // `child_blocks()` is one level deep: the document's only direct child
        // is the section, not the list and paragraphs nested inside it.
        let doc = Parser::default().parse("== Section\n\n* one\n* two\n");

        let child_contexts: Vec<_> = doc
            .child_blocks()
            .map(|b| b.resolved_context().as_ref().to_string())
            .collect();

        assert_eq!(child_contexts, vec!["section"]);

        // On a `Block`, `child_blocks()` returns that block's own direct
        // children (the section's list), still without recursing.
        let section = doc.child_blocks().next().unwrap();
        let section_child_contexts: Vec<_> = section
            .child_blocks()
            .map(|b| b.resolved_context().as_ref().to_string())
            .collect();

        assert_eq!(section_child_contexts, vec!["list"]);
    }

    #[test]
    fn child_blocks_reaches_markdown_quote_children() {
        // Regression for #894: a Markdown-style blockquote's children are not
        // exposed through a bare structural walk, but `child_blocks()` reaches
        // them.
        let doc = Parser::default().parse("> A quoted paragraph.\n");

        let quote = doc.child_blocks().next().unwrap();
        assert_eq!(quote.resolved_context().as_ref(), "quote");

        let quote_child_contexts: Vec<_> = quote
            .child_blocks()
            .map(|b| b.resolved_context().as_ref().to_string())
            .collect();

        assert_eq!(quote_child_contexts, vec!["paragraph"]);
    }

    #[test]
    fn leaf_block_types_report_no_child_blocks() {
        // Every leaf block type answers its inherent `child_blocks()` with an
        // empty iterator.
        // The trailing section (a non-leaf block) exercises the `_` arm below.
        let doc = Parser::default().parse(
            "A paragraph.\n\nimage::sunset.jpg[]\n\n----\nlisting\n----\n\n|===\n|cell\n|===\n\n'''\n\n== Section\n\nInside.\n",
        );

        let mut saw_simple = false;
        let mut saw_media = false;
        let mut saw_raw = false;
        let mut saw_table = false;
        let mut saw_break = false;

        for block in doc.descendant_blocks() {
            match block {
                Block::Simple(b) => {
                    assert_eq!(b.child_blocks().count(), 0);
                    saw_simple = true;
                }
                Block::Media(b) => {
                    assert_eq!(b.child_blocks().count(), 0);
                    saw_media = true;
                }
                Block::RawDelimited(b) => {
                    assert_eq!(b.child_blocks().count(), 0);
                    saw_raw = true;
                }
                Block::Table(b) => {
                    assert_eq!(b.child_blocks().count(), 0);
                    saw_table = true;
                }
                Block::Break(b) => {
                    assert_eq!(b.child_blocks().count(), 0);
                    saw_break = true;
                }
                _ => {}
            }
        }

        // Ensure the fixture actually exercised each leaf type.
        assert!(saw_simple && saw_media && saw_raw && saw_table && saw_break);
    }

    #[test]
    fn child_blocks_does_not_enter_table_cells() {
        // A table reports no direct child blocks; its AsciiDoc cell content is
        // a separate nested document, reachable only through
        // `find_blocks` with `traverse_documents`.
        let doc = Parser::default().parse("|===\na| Cell _text_.\n|===\n");

        let table = doc.child_blocks().next().unwrap();
        assert_eq!(table.resolved_context().as_ref(), "table");
        assert_eq!(table.child_blocks().count(), 0);
    }

    #[test]
    fn child_blocks_debug_is_opaque() {
        let doc = Parser::default().parse("Para one.\n\nPara two.\n");

        // The hidden container is not exposed, whether the iterator is over a
        // slice or empty.
        assert_eq!(format!("{:?}", doc.child_blocks()), "ChildBlocks { .. }");

        let para = doc.child_blocks().next().unwrap();
        assert_eq!(format!("{:?}", para.child_blocks()), "ChildBlocks { .. }");
    }

    #[test]
    fn inherent_child_blocks_keep_the_source_lifetime() {
        use crate::{
            HasSpan, Span,
            blocks::{CompoundDelimitedBlock, ListBlock, SectionBlock},
        };

        // These helpers return source-lifetime data from a child without
        // requiring the caller to borrow the parent for the whole source
        // lifetime (#1607). That they compile is the point of the test.
        fn first_child_span<'src>(section: &SectionBlock<'src>) -> Option<Span<'src>> {
            section.child_blocks().next().map(|child| child.span())
        }

        fn first_item_span<'src>(list: &ListBlock<'src>) -> Option<Span<'src>> {
            list.child_blocks().next().map(|item| item.span())
        }

        fn first_nested_span<'src>(compound: &CompoundDelimitedBlock<'src>) -> Option<Span<'src>> {
            compound.child_blocks().next().map(|child| child.span())
        }

        let doc = Parser::default().parse("== Section\n\nPara.\n\n* item\n\n====\nInside.\n====\n");

        let Block::Section(section) = doc.child_blocks().next().unwrap() else {
            panic!("expected a section");
        };
        assert_eq!(first_child_span(section).unwrap().data(), "Para.");

        let mut children = section.child_blocks().skip(1);

        let Block::List(list) = children.next().unwrap() else {
            panic!("expected a list");
        };
        assert_eq!(first_item_span(list).unwrap().data(), "* item");

        let Block::CompoundDelimited(example) = children.next().unwrap() else {
            panic!("expected an example block");
        };
        assert_eq!(first_nested_span(example).unwrap().data(), "Inside.");
    }
}
