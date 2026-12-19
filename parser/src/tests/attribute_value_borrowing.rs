//! Verifies that the document-attribute readers lend a stored value rather than
//! copying it, while values computed at read time are still returned (owned),
//! and covers the public [`InterpretedValue`] helpers.

use std::borrow::Cow;

use crate::{Parser, SafeMode, document::InterpretedValue, parser::ModificationContext};

#[test]
fn stored_value_is_borrowed() {
    // A value the builder API stored is lent by the configured parser ...
    let parser =
        Parser::default().with_intrinsic_attribute("greeting", "hi", ModificationContext::Anywhere);
    let from_parser = parser.attribute_value("greeting");
    assert!(matches!(from_parser, Cow::Borrowed(_)));
    assert_eq!(from_parser.as_str(), Some("hi"));

    // ... and one the document assigned is lent by the parsed document.
    let doc = Parser::default().parse(":greeting: hello\n\nbody");
    let from_doc = doc.attribute_value("greeting");
    assert!(matches!(from_doc, Cow::Borrowed(_)));
    assert_eq!(from_doc.as_str(), Some("hello"));
}

#[test]
fn value_less_and_unset_attributes_are_borrowed() {
    let mut parser = Parser::default();
    let doc = parser.parse(":flag:\n:gone!:\n\nbody");

    let flag = doc.attribute_value("flag");
    assert!(matches!(flag, Cow::Borrowed(InterpretedValue::Set)));
    assert_eq!(flag.as_str(), None);
    assert!(flag.is_set());

    let gone = doc.attribute_value("gone");
    assert!(matches!(gone, Cow::Borrowed(InterpretedValue::Unset)));
    assert_eq!(gone.as_str(), None);
    assert!(!gone.is_set());
}

#[test]
fn missing_attribute_reads_as_unset() {
    let parser = Parser::default();
    let missing = parser.attribute_value("no-such-attribute");
    assert_eq!(*missing, InterpretedValue::Unset);
    assert!(!missing.is_set());
}

#[test]
fn counter_value_is_computed() {
    let doc = Parser::default().parse("{counter:hits} {counter:hits}");
    let from_doc = doc.attribute_value("hits");
    assert!(matches!(from_doc, Cow::Owned(_)));
    assert_eq!(from_doc.as_str(), Some("2"));
}

#[test]
fn masked_docdir_is_computed() {
    let parser = Parser::default()
        .with_safe_mode(SafeMode::Server)
        .with_intrinsic_attribute("docdir", "/some/dir", ModificationContext::ApiOnly);

    let docdir = parser.attribute_value("docdir");
    assert!(matches!(docdir, Cow::Owned(_)));
    assert_eq!(docdir.as_str(), Some(""));
    assert!(docdir.is_set());
}

#[test]
fn empty_value_is_set() {
    assert!(InterpretedValue::Value(String::new()).is_set());
    assert_eq!(InterpretedValue::Value(String::new()).as_str(), Some(""));
}

#[test]
fn compares_with_an_owned_value_in_either_order() {
    let mut parser = Parser::default();
    let doc = parser.parse(":greeting: hello\n\nbody");
    let expected = InterpretedValue::Value("hello".to_owned());

    assert!(doc.attribute_value("greeting") == expected);
    assert!(expected == doc.attribute_value("greeting"));
    assert!(doc.attribute_value("greeting") != InterpretedValue::Set);
    assert!(InterpretedValue::Unset != doc.attribute_value("greeting"));
}

#[test]
fn unset_relfilesuffix_follows_outfilesuffix_ownership() {
    let parser = Parser::default();
    let relfilesuffix = parser.attribute_value("relfilesuffix");
    assert!(matches!(relfilesuffix, Cow::Borrowed(_)));
    assert_eq!(relfilesuffix.as_str(), Some(".html"));
}
