//! An attribute entry between block metadata (title, anchor, attribute list)
//! and the block it decorates takes effect, and the metadata carries on to
//! that block. The expected results come from Asciidoctor 2.0.26.

use crate::{
    Parser,
    blocks::{
        Block, FindBlocks, IsBlock,
        metadata::{BlockMetadata, MetadataContext},
    },
    document::InterpretedValue,
};

/// Asserts that `block` is the attribute entry `:name: value`.
fn assert_attribute_entry(block: &Block<'_>, name: &str, value: &str) {
    let Block::DocumentAttribute(attr) = block else {
        panic!("expected an attribute entry, got {block:?}");
    };

    assert_eq!(attr.name().data(), name);
    assert_eq!(attr.value(), &InterpretedValue::Value(value.to_owned()));
}

#[test]
fn title_then_attribute_entry() {
    let doc = Parser::default().parse(".T\n:foo: bar\n\n{foo}");

    let blocks: Vec<_> = doc.child_blocks().collect();
    assert_eq!(blocks.len(), 2);

    assert_attribute_entry(blocks[0], "foo", "bar");

    assert_eq!(blocks[1].title(), Some("T"));
    assert_eq!(blocks[1].rendered_html_content(), Some("bar"));

    assert!(doc.warnings().next().is_none());
}

#[test]
fn anchor_and_attrlist_interleaved_with_attribute_entries() {
    let doc = Parser::default().parse("[[x]]\n:foo: bar\n[.r]\n:baz: q\n{foo}{baz}");

    let blocks: Vec<_> = doc.child_blocks().collect();
    assert_eq!(blocks.len(), 3);

    assert_attribute_entry(blocks[0], "foo", "bar");
    assert_attribute_entry(blocks[1], "baz", "q");

    assert_eq!(blocks[2].id(), Some("x"));
    assert_eq!(blocks[2].roles(), vec!["r"]);
    assert_eq!(blocks[2].rendered_html_content(), Some("barq"));

    assert!(doc.catalog().contains_id("x"));
    assert!(doc.warnings().next().is_none());
}

#[test]
fn later_metadata_sees_attribute_entry() {
    // The entry is applied before the attribute list that follows it is
    // parsed, so that list can refer to it.
    let doc = Parser::default().parse(".T\n:r: myrole\n[.{r}]\npara");

    let blocks: Vec<_> = doc.child_blocks().collect();
    assert_eq!(blocks.len(), 2);

    assert_attribute_entry(blocks[0], "r", "myrole");

    assert_eq!(blocks[1].title(), Some("T"));
    assert_eq!(blocks[1].roles(), vec!["myrole"]);
    assert_eq!(blocks[1].rendered_html_content(), Some("para"));
}

#[test]
fn blank_lines_around_attribute_entry() {
    let doc = Parser::default().parse(".T\n\n:foo: bar\n\n{foo}");

    let blocks: Vec<_> = doc.child_blocks().collect();
    assert_eq!(blocks.len(), 2);

    assert_attribute_entry(blocks[0], "foo", "bar");

    assert_eq!(blocks[1].title(), Some("T"));
    assert_eq!(blocks[1].rendered_html_content(), Some("bar"));

    assert!(doc.warnings().next().is_none());
}

#[test]
fn metadata_and_attribute_entry_before_list() {
    let doc = Parser::default().parse("[[x]]\n:foo: bar\n* li {foo}");

    let blocks: Vec<_> = doc.child_blocks().collect();
    assert_eq!(blocks.len(), 2);

    assert_attribute_entry(blocks[0], "foo", "bar");

    let list = blocks[1];
    assert!(matches!(list, Block::List(_)));
    assert_eq!(list.id(), Some("x"));

    let item = list.child_blocks().next().unwrap();
    let paragraph = item.child_blocks().next().unwrap();
    assert_eq!(paragraph.rendered_html_content(), Some("li bar"));
}

#[test]
fn metadata_and_attribute_entry_before_section() {
    // The section-boundary look-ahead also sees past the entry, so `B` is a
    // peer of `A` rather than nested in it, and it takes the anchor.
    let doc = Parser::default().parse("== A\n\n[[s]]\n:foo: bar\n== B\n\n{foo}");

    let blocks: Vec<_> = doc.child_blocks().collect();
    assert_eq!(blocks.len(), 3);

    assert!(matches!(blocks[0], Block::Section(_)));
    assert_eq!(blocks[0].child_blocks().count(), 0);

    assert_attribute_entry(blocks[1], "foo", "bar");

    let section_b = blocks[2];
    assert!(matches!(section_b, Block::Section(_)));
    assert_eq!(section_b.id(), Some("s"));

    let paragraph = section_b.child_blocks().next().unwrap();
    assert_eq!(paragraph.rendered_html_content(), Some("bar"));

    assert!(doc.catalog().contains_id("s"));
}

#[test]
fn leveloffset_entry_between_metadata_and_section() {
    // The section-boundary look-ahead applies the entry too, so `B`, which the
    // entry shifts to level 2, is nested in `A` rather than ending it.
    let doc = Parser::default().parse("== A\n\n[[s]]\n:leveloffset: +1\n== B\n\nbody");

    let blocks: Vec<_> = doc.child_blocks().collect();
    assert_eq!(blocks.len(), 1);

    let Block::Section(section_a) = blocks[0] else {
        panic!("expected a section, got {:?}", blocks[0]);
    };
    assert_eq!(section_a.level(), 1);

    let children: Vec<_> = section_a.child_blocks().collect();
    assert_eq!(children.len(), 2);

    assert_attribute_entry(children[0], "leveloffset", "+1");

    let Block::Section(section_b) = children[1] else {
        panic!("expected a section, got {:?}", children[1]);
    };
    assert_eq!(section_b.level(), 2);
    assert_eq!(section_b.id(), Some("s"));
}

#[test]
fn dangling_literal_metadata_applies_attribute_entry_once() {
    // `[literal]` metadata with nothing below the entry decorates no block. The
    // entry must be read only once, so the counter advances only once.
    let doc = Parser::default().parse("intro\n\n[literal]\n:foo: {counter:n}\n");

    let blocks: Vec<_> = doc.child_blocks().collect();
    assert_eq!(blocks.len(), 2);

    assert_attribute_entry(blocks[1], "foo", "1");

    assert_eq!(
        doc.attribute_value("n"),
        InterpretedValue::Value("1".to_owned())
    );
}

#[test]
fn attribute_entry_in_list_continuation() {
    let doc = Parser::default().parse("* item\n+\n.T\n:foo: bar\n{foo}");

    let list = doc.child_blocks().next().unwrap();
    let item = list.child_blocks().next().unwrap();

    // As elsewhere in a list item, the attribute entry takes effect but is not
    // one of the item's blocks.
    let item_blocks: Vec<_> = item.child_blocks().collect();
    assert_eq!(item_blocks.len(), 2);

    assert_eq!(item_blocks[0].rendered_html_content(), Some("item"));

    assert_eq!(item_blocks[1].title(), Some("T"));
    assert_eq!(item_blocks[1].rendered_html_content(), Some("bar"));

    assert_eq!(
        doc.attribute_value("foo"),
        InterpretedValue::Value("bar".to_owned())
    );
}

#[test]
fn metadata_without_block_after_attribute_entry() {
    // The entry still takes effect; the title, which decorates nothing, is
    // dropped rather than rendered as text.
    let doc = Parser::default().parse(".T\n:foo: bar\n");

    let blocks: Vec<_> = doc.child_blocks().collect();
    assert_eq!(blocks.len(), 1);

    assert_attribute_entry(blocks[0], "foo", "bar");

    assert_eq!(
        doc.attribute_value("foo"),
        InterpretedValue::Value("bar".to_owned())
    );
}

#[test]
fn speculative_metadata_parse_stops_at_attribute_entry() {
    // `BlockMetadata::parse` is used for look-ahead, so it must leave the
    // attribute entry unread and the parser's attributes untouched.
    let mut parser = Parser::default();

    let metadata = BlockMetadata::parse(
        crate::Span::new(".T\n:foo: bar\n{foo}"),
        MetadataContext::Block,
        &mut parser,
    )
    .item;

    assert_eq!(metadata.title_str(), Some("T"));
    assert_eq!(metadata.block_start.data(), ":foo: bar\n{foo}");
    assert!(metadata.attribute_entries.is_empty());

    assert_eq!(parser.attribute_value("foo"), InterpretedValue::Unset);
}

#[test]
fn attribute_entry_without_metadata_is_unchanged() {
    // With no metadata before it, an attribute entry in the body is its own
    // block as always, and the paragraph after it is untitled. (The leading
    // paragraph keeps the entry out of the document header.)
    let doc = Parser::default().parse("intro\n\n:foo: bar\n{foo}");

    let blocks: Vec<_> = doc.child_blocks().collect();
    assert_eq!(blocks.len(), 3);

    assert_attribute_entry(blocks[1], "foo", "bar");

    assert!(blocks[2].title().is_none());
    assert_eq!(blocks[2].rendered_html_content(), Some("bar"));
}
