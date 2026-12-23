//! **Block elements** form the main structure of an AsciiDoc document, starting
//! with the document itself.
//!
//! A block element (aka **block**) is a discrete, line-oriented chunk of
//! content in an AsciiDoc document. Once parsed, that chunk of content becomes
//! a block element in the parsed document model. Certain blocks may contain
//! other blocks, so we say that blocks can be nested. The converter visits each
//! block in turn, in document order, converting it to a corresponding chunk of
//! output.
//!
//! ## Design discussion
//!
//! There are two data structures that express blocks in the asciidoc-parser
//! crate:
//!
//! * [`Block`] is an enum that contains the common built-in block types
//!   understood by this parser
//! * [`IsBlock`] is a trait that describes the common properties of a block
//!   data structure that might be provided outside of this crate
//!
//! This duality exists because we sought to avoid the overhead of `Box<dyn
//! Block>` throughout the codebase, but also needed to provide for
//! externally-described block types.

mod admonition;
pub use admonition::AdmonitionBlock;
pub(crate) use admonition::starts_with_admonition_label;

mod block;
pub use block::Block;

mod r#break;
pub use r#break::{Break, BreakType};

pub(crate) mod caption;

mod common_metadata;
pub(crate) use common_metadata::CommonMetadata;

mod compound_delimited;
pub use compound_delimited::{CompoundDelimitedBlock, CompoundDelimitedContext};

mod context;
pub use context::{AdmonitionVariant, BuiltInContext};
pub(crate) use context::{context_accepts_style, is_built_in_context, is_paragraph_style};

mod find;
pub use find::{
    BlockSelector, ChildBlocks, Descend, Descendants, FindBlocks, FindBlocksIter, TraverseBlocks,
};

mod is_block;
pub(crate) use is_block::sealed::Sealed as IsBlockSealed;
pub use is_block::{ContentModel, IsBlock};

mod list;
pub use list::{ListBlock, ListType};

mod list_item;
pub use list_item::ListItem;

mod list_item_marker;
pub use list_item_marker::ListItemMarker;

pub(crate) mod macro_attrlist;

mod media;
pub use media::{MediaBlock, MediaType};

pub(crate) mod metadata;
pub(crate) mod parse_utils;

mod preamble;
pub use preamble::Preamble;

pub(crate) mod quote;
pub use quote::{QuoteBlock, QuoteBlockType};

mod raw_delimited;
pub use raw_delimited::RawDelimitedBlock;

mod section;
pub use section::{SectionBlock, SectionNumber, SectionType};
pub(crate) use section::{
    match_embedded_section_anchor, root_section_sequence_warnings, strip_symmetric_title_close,
};

pub(crate) mod simple;
pub use simple::{SimpleBlock, SimpleBlockStyle};

mod table;
pub use table::{
    AsciiDocCell, ColumnStyle, DataFormat, Frame, Grid, HorizontalAlignment, Stripes, TableBlock,
    TableCell, TableCellContent, TableColumn, TableRow, VerticalAlignment,
};

mod toc;
pub use toc::TocBlock;

mod source_language;
pub(crate) use source_language::{
    fenced_code_attrlist, fenced_code_linenums, promoted_listing_attrlist, source_block_attrlist,
};

pub(crate) mod verbatim_indent;
pub(crate) use verbatim_indent::adjust_verbatim_indentation;

#[cfg(test)]
mod tests;
