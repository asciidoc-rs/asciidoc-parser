//! [`IsBlock`] is dyn-compatible: blocks of different concrete types can be
//! handled together as `&dyn IsBlock`.
//!
//! The crate also carries a compile-time check next to the trait itself; these
//! tests exercise the trait's methods through a trait object, so a change that
//! made one of them uncallable on `dyn IsBlock` would fail here.

use crate::{
    Parser,
    blocks::{Block, ContentModel, FindBlocks, IsBlock},
};

/// Collects the IDs of a heterogeneous set of blocks through the trait object.
fn ids<'a, 'src: 'a>(blocks: &[&'a dyn IsBlock<'src>]) -> Vec<Option<&'a str>> {
    blocks.iter().map(|block| block.id()).collect()
}

#[test]
fn mixed_block_types_behind_one_trait_object() {
    let doc = Parser::default().parse("[#intro%step]\nSome text.\n\n[%always]\n<<<");

    let mut blocks = doc.child_blocks();
    let first = blocks.next().unwrap();
    let second = blocks.next().unwrap();

    let Block::Simple(simple) = first else {
        panic!("expected a simple block, got {first:?}");
    };
    let Block::Break(brk) = second else {
        panic!("expected a break, got {second:?}");
    };

    let objects: [&dyn IsBlock<'_>; 4] = [&doc, first, simple, brk];

    assert_eq!(ids(&objects), [None, Some("intro"), Some("intro"), None]);

    let contexts: Vec<_> = objects
        .iter()
        .map(|block| block.resolved_context().to_string())
        .collect();
    assert_eq!(
        contexts,
        ["document", "paragraph", "paragraph", "page_break"]
    );

    assert_eq!(objects[0].content_model(), ContentModel::Compound);
    assert_eq!(objects[1].content_model(), ContentModel::Simple);
    assert_eq!(objects[3].content_model(), ContentModel::Empty);
}

#[test]
fn has_option_through_trait_object() {
    let doc = Parser::default().parse("[%step%open]\nSome text.");
    let block: &dyn IsBlock<'_> = doc.child_blocks().next().unwrap();

    assert!(block.has_option("step"));

    // `has_option` takes `&str`, so an owned name is passed by reference.
    let name = String::from("open");
    assert!(block.has_option(&name));

    assert!(!block.has_option("collapsible"));

    let doc: &dyn IsBlock<'_> = &doc;
    assert!(!doc.has_option("step"));
}
