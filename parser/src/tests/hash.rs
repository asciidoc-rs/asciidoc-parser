//! Verifies that the public AST / output types can be used as `HashMap` /
//! `HashSet` keys.

use std::collections::{HashMap, HashSet};

use crate::{
    Parser, Span,
    blocks::{Block, FindBlocks},
    warnings::WarningKind,
};

#[test]
fn span_is_hashable() {
    let mut spans = HashSet::new();
    spans.insert(Span::new("abc"));
    spans.insert(Span::new("abc"));
    spans.insert(Span::new("def"));

    assert_eq!(spans.len(), 2);
}

#[test]
fn warning_type_buckets_by_variant() {
    let mut counts: HashMap<WarningKind, usize> = HashMap::new();

    *counts
        .entry(WarningKind::AttributeValueMissingTerminatingQuote)
        .or_default() += 1;
    *counts
        .entry(WarningKind::AttributeValueMissingTerminatingQuote)
        .or_default() += 1;
    *counts.entry(WarningKind::EmptyShorthandName).or_default() += 1;

    assert_eq!(
        counts[&WarningKind::AttributeValueMissingTerminatingQuote],
        2
    );
    assert_eq!(counts[&WarningKind::EmptyShorthandName], 1);
}

#[test]
fn blocks_and_content_key_a_hashset() {
    let doc = Parser::default().parse("Para one.\n\nPara two.\n");

    // `Block` (and, transitively, the `Content` it holds) can key a `HashSet`.
    let mut blocks: HashSet<&Block<'_>> = HashSet::new();
    for block in doc.child_blocks() {
        blocks.insert(block);
    }

    assert_eq!(blocks.len(), 2);
}

#[test]
fn a_table_with_an_asciidoc_cell_is_hashable() {
    // An AsciiDoc (`a|`) table cell carries a `ResolvedAttributes` snapshot,
    // whose `Hash` is hand-written (its `HashMap` fields can not derive it).
    // Hashing the enclosing block exercises that path.
    let doc = Parser::default().parse("|===\na| A nested _paragraph_.\n|===\n");

    let mut blocks: HashSet<&Block<'_>> = HashSet::new();
    for block in doc.child_blocks() {
        blocks.insert(block);
    }

    assert_eq!(blocks.len(), 1);
}

#[test]
fn inline_variant_enums_are_hashable() {
    use crate::{
        document::RefType,
        inlines::{LinkForm, RefVariant, SpanForm, StyleVariant},
        parser::CharacterReplacementType,
    };

    fn distinct<T: std::hash::Hash + Eq>(items: impl IntoIterator<Item = T>) -> usize {
        items.into_iter().collect::<HashSet<T>>().len()
    }

    assert_eq!(
        distinct([
            StyleVariant::Strong,
            StyleVariant::Strong,
            StyleVariant::Emphasis
        ]),
        2
    );
    assert_eq!(
        distinct([SpanForm::Constrained, SpanForm::Unconstrained]),
        2
    );
    assert_eq!(
        distinct([LinkForm::Macro, LinkForm::Macro, LinkForm::Email]),
        2
    );
    assert_eq!(distinct([RefVariant::Link, RefVariant::Xref]), 2);
    assert_eq!(
        distinct([
            CharacterReplacementType::Copyright,
            CharacterReplacementType::CharacterReference("amp".to_owned()),
            CharacterReplacementType::CharacterReference("amp".to_owned()),
        ]),
        2
    );

    // `RefType` is also `Copy`: using `a` after moving it into the set
    // compiles only because it is copied.
    let a = RefType::Anchor;
    assert_eq!(distinct([a, RefType::Section, RefType::Bibliography, a]), 3);
}
