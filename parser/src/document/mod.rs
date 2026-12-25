//! Describes the top-level document structure.

mod attribute;
pub(crate) use attribute::is_attribute_entry_pass_macro;
pub use attribute::{Attribute, InterpretedValue};

mod attribute_inlines;
pub use attribute_inlines::AttributeInlines;

mod author;
pub use author::Author;
pub(crate) use author::{
    AuthorAttributeText, is_author_attribute, mark_special_characters,
    resolve_attribute_references, set_author_metadata, set_author_metadata_with,
};

mod author_line;
pub use author_line::{AuthorLine, Authors};

mod catalog;
pub use catalog::{Catalog, FootnoteEntry, ImageReference, RefEntry, RefType};
pub(crate) use catalog::{
    CatalogAssets, CatalogCheckpoint, DuplicateIdError, TakenFootnotes, folds_by_index,
};

mod docinfo;
pub(crate) use docinfo::Docinfo;
pub use docinfo::DocinfoLocation;

mod document;
#[cfg(test)]
pub(crate) use document::first_inline_candidate;
pub use document::{Document, Warnings};

mod header;
pub use header::{Comments, Header, HeaderAttributes};
pub(crate) use header::{
    is_document_metadata_line, leading_run_style_is_discrete, metadata_line_block_style,
    metadata_line_block_style_is_discrete, title_marker,
};

mod revision_line;
pub use revision_line::RevisionLine;

pub(crate) mod title_freeze;

pub(crate) mod title_refs;

mod toc;
pub(crate) use toc::TocConfig;
pub use toc::TocMode;
