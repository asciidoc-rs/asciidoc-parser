//! Compile-time checks that public accessors borrow `self` only for as long as
//! their result needs it.
//!
//! An accessor that took `&'src self` tied the borrow of the receiver to the
//! whole source lifetime, so a caller could not drop or move the value while a
//! result was alive, even when that result (a source [`Span`]) did not borrow
//! from the receiver at all. Each test here only compiles when the receiver is
//! borrowed for the shorter `&self` lifetime.

use crate::{
    Parser, Span,
    blocks::{Block, FindBlocks, IsBlock},
    document::Header,
};

/// Consumes `block` and returns a span into the source, which outlives it.
fn title_source_of<'src>(block: Block<'src>) -> Option<Span<'src>> {
    block.title_source()
}

/// Consumes `block` and returns a span into the source, which outlives it.
fn anchor_of<'src>(block: Block<'src>) -> Option<Span<'src>> {
    block.anchor()
}

/// Consumes `header` and returns a span into the source, which outlives it.
fn header_title_source_of<'src>(header: Header<'src>) -> Option<Span<'src>> {
    header.title_source()
}

/// Reads an ID through the trait from a borrow shorter than `'src`.
fn id_of<'a, 'src: 'a, B: IsBlock<'src>>(block: &'a B) -> Option<&'a str> {
    block.id()
}

#[test]
fn block_spans_outlive_the_block() {
    let doc = Parser::default().parse("[[anchor]]\n.Title\nSome text.");
    let block = doc.child_blocks().next().unwrap();

    let title = title_source_of(block.clone()).unwrap();
    let anchor = anchor_of(block.clone()).unwrap();

    assert_eq!(title.data(), "Title");
    assert_eq!(anchor.data(), "anchor");
}

#[test]
fn header_span_outlives_the_header() {
    let doc = Parser::default().parse("= Document Title\n\nBody.");

    let title = header_title_source_of(doc.header().clone()).unwrap();

    assert_eq!(title.data(), "Document Title");
}

#[test]
fn block_can_move_while_span_is_alive() {
    let doc = Parser::default().parse(".Title\n[#an-id.role%opt]\nSome text.");
    let block = doc.child_blocks().next().unwrap().clone();

    let title = block.title_source().unwrap();
    assert_eq!(id_of(&block), Some("an-id"));
    assert_eq!(block.roles(), ["role"]);
    assert!(block.has_option("opt"));

    let moved = block;
    drop(moved);

    assert_eq!(title.data(), "Title");
}
