//! Verifies that each [`Parser`] builder setting can be read back through its
//! matching accessor.

use crate::{
    Parser,
    attributes::Attrlist,
    parser::{
        DocinfoFileHandler, IncludeFileHandler, IncludeResolution, InlineRenderer, PathResolver,
        ReferenceTime,
    },
};

#[derive(Debug)]
struct MarkerRenderer;

impl InlineRenderer for MarkerRenderer {}

#[derive(Debug)]
struct MarkerPathResolver;

impl PathResolver for MarkerPathResolver {
    fn web_path(&self, target: &str, _start: Option<&str>) -> String {
        format!("marker/{target}")
    }
}

#[derive(Debug)]
struct MarkerIncludeHandler;

impl IncludeFileHandler for MarkerIncludeHandler {
    fn resolve_target<'src>(
        &self,
        _source: Option<&str>,
        _target: &str,
        _attrlist: &Attrlist<'src>,
        _parser: &Parser,
    ) -> IncludeResolution {
        IncludeResolution::NotFound
    }
}

#[derive(Debug)]
struct MarkerDocinfoHandler;

impl DocinfoFileHandler for MarkerDocinfoHandler {
    fn resolve_docinfo(
        &self,
        _docinfodir: Option<&str>,
        _file_name: &str,
        _parser: &Parser,
    ) -> Option<String> {
        None
    }
}

#[test]
fn defaults() {
    let parser = Parser::default();

    assert_eq!(
        format!("{:?}", parser.inline_renderer()),
        "HtmlInlineRenderer"
    );
    assert!(format!("{:?}", parser.path_resolver()).starts_with("DefaultPathResolver"));
    assert!(parser.include_file_handler().is_none());
    assert!(parser.docinfo_file_handler().is_none());
    assert!(parser.primary_file_name().is_none());
    assert!(!parser.catalog_assets());
    assert!(parser.reference_time().is_none());
    assert!(parser.input_mtime().is_none());
}

#[test]
fn configured_values_are_reported() {
    let parser = Parser::default()
        .with_inline_renderer(MarkerRenderer)
        .with_path_resolver(MarkerPathResolver)
        .with_include_file_handler(MarkerIncludeHandler)
        .with_docinfo_file_handler(MarkerDocinfoHandler)
        .with_primary_file_name("dir/mydoc.adoc")
        .with_catalog_assets(true)
        .with_reference_time(ReferenceTime::from_unix_timestamp(1_000))
        .with_input_mtime(ReferenceTime::from_unix_timestamp(2_000));

    assert_eq!(format!("{:?}", parser.inline_renderer()), "MarkerRenderer");
    assert_eq!(
        parser.path_resolver().web_path("a.png", None),
        "marker/a.png"
    );
    assert_eq!(
        format!("{:?}", parser.include_file_handler().unwrap()),
        "MarkerIncludeHandler"
    );
    assert_eq!(
        format!("{:?}", parser.docinfo_file_handler().unwrap()),
        "MarkerDocinfoHandler"
    );
    assert_eq!(parser.primary_file_name(), Some("dir/mydoc.adoc"));
    assert!(parser.catalog_assets());
    assert_eq!(
        parser.reference_time(),
        Some(&ReferenceTime::from_unix_timestamp(1_000))
    );
    assert_eq!(
        parser.input_mtime(),
        Some(&ReferenceTime::from_unix_timestamp(2_000))
    );
}
