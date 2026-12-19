//! Regression tests for attributes that a document must not be able to set for
//! itself, at every safe mode:
//!
//!   * `allow-uri-read`, which permits content (such as an `include::` target)
//!     to be read from a URI, can only be enabled from the API; and
//!   * the per-mode `safe-mode-*` flags cannot be defined by a document, so a
//!     conditional cannot be made to report a safe mode that is not in effect.

use crate::tests::prelude::{inline_file_handler::InlineFileHandler, *};

const ALL_SAFE_MODES: [SafeMode; 4] = [
    SafeMode::Unsafe,
    SafeMode::Safe,
    SafeMode::Server,
    SafeMode::Secure,
];

const URI: &str = "https://example.org/remote.adoc";
const REMOTE_CONTENT: &str = "REMOTE CONTENT";

/// Builds a parser at `safe` whose include handler resolves [`URI`] to
/// [`REMOTE_CONTENT`].
fn uri_parser(safe: SafeMode) -> Parser {
    Parser::default()
        .with_safe_mode(safe)
        .with_primary_file_name("main.adoc")
        .with_include_file_handler(InlineFileHandler::from_pairs([(URI, REMOTE_CONTENT)]))
}

fn locked_warnings(doc: &crate::Document, name: &str) -> usize {
    doc.warnings()
        .filter(|w| {
            w.kind
                == WarningKind::AttributeValueIsLocked {
                    name: name.to_owned(),
                }
        })
        .count()
}

#[test]
fn document_cannot_enable_allow_uri_read_in_header() {
    for safe in ALL_SAFE_MODES {
        let mut parser = uri_parser(safe);
        let source = format!("= Title\n:allow-uri-read:\n\ninclude::{URI}[]\n");
        let doc = parser.parse(&source);

        assert_eq!(
            locked_warnings(&doc, "allow-uri-read"),
            1,
            "{safe:?}: expected a locked-attribute warning"
        );

        assert!(
            !parser.is_attribute_set("allow-uri-read"),
            "{safe:?}: allow-uri-read became set"
        );

        // The include is not fetched; it falls back to a link to the target.
        let paras = rendered_paragraphs(&doc);
        assert!(
            paras.iter().all(|p| !p.contains(REMOTE_CONTENT)),
            "{safe:?}: URI content was fetched: {paras:?}"
        );

        assert!(
            paras.iter().any(|p| p.contains(&format!("href=\"{URI}\""))),
            "{safe:?}: expected a link fallback, was: {paras:?}"
        );
    }
}

#[test]
fn document_cannot_enable_allow_uri_read_in_body() {
    for safe in ALL_SAFE_MODES {
        let mut parser = uri_parser(safe);
        let source = format!("First paragraph.\n\n:allow-uri-read:\n\ninclude::{URI}[]\n");
        let doc = parser.parse(&source);

        assert_eq!(
            locked_warnings(&doc, "allow-uri-read"),
            1,
            "{safe:?}: expected a locked-attribute warning"
        );

        let paras = rendered_paragraphs(&doc);
        assert!(
            paras.iter().all(|p| !p.contains(REMOTE_CONTENT)),
            "{safe:?}: URI content was fetched: {paras:?}"
        );
    }
}

#[test]
fn allow_uri_read_is_unset_by_default() {
    for safe in ALL_SAFE_MODES {
        let mut parser = uri_parser(safe);
        let doc = parser.parse("ifdef::allow-uri-read[]\nDEFINED\nendif::[]\n");

        assert!(!parser.is_attribute_set("allow-uri-read"), "{safe:?}");
        assert!(rendered_paragraphs(&doc).is_empty(), "{safe:?}");
    }
}

#[test]
fn api_can_enable_allow_uri_read() {
    for safe in ALL_SAFE_MODES {
        let mut parser = uri_parser(safe).with_intrinsic_attribute(
            "allow-uri-read",
            "",
            ModificationContext::ApiOnly,
        );

        // A document attempt to turn the API-granted permission back off is
        // rejected as well.
        let source = format!(":allow-uri-read!:\n\ninclude::{URI}[]\n");
        let doc = parser.parse(&source);

        assert_eq!(locked_warnings(&doc, "allow-uri-read"), 1, "{safe:?}");
        assert!(parser.is_attribute_set("allow-uri-read"), "{safe:?}");

        // The permission takes effect below `SafeMode::Secure`; in secure mode
        // a URI include is always converted to a link.
        let paras = rendered_paragraphs(&doc);
        let fetched = paras.iter().any(|p| p.contains(REMOTE_CONTENT));
        assert_eq!(fetched, safe < SafeMode::Secure, "{safe:?}: {paras:?}");
    }
}

/// The name of the `safe-mode-*` flag for `safe`.
fn flag_for(safe: SafeMode) -> &'static str {
    match safe {
        SafeMode::Unsafe => "safe-mode-unsafe",
        SafeMode::Safe => "safe-mode-safe",
        SafeMode::Server => "safe-mode-server",
        SafeMode::Secure => "safe-mode-secure",
    }
}

#[test]
fn issue_1472_document_cannot_define_inactive_safe_mode_flag() {
    for safe in ALL_SAFE_MODES {
        for other in ALL_SAFE_MODES.into_iter().filter(|m| *m != safe) {
            let flag = flag_for(other);

            for source in [
                format!("= Title\n:{flag}:\n\nifdef::{flag}[]\nDEFINED\nendif::[]\n"),
                format!("First paragraph.\n\n:{flag}:\n\nifdef::{flag}[]\nDEFINED\nendif::[]\n"),
            ] {
                let mut parser = Parser::default().with_safe_mode(safe);
                let doc = parser.parse(&source);

                assert_eq!(
                    locked_warnings(&doc, flag),
                    1,
                    "{safe:?}: expected a locked-attribute warning for {flag}"
                );

                assert!(
                    !parser.has_attribute(flag),
                    "{safe:?}: {flag} became defined"
                );

                assert!(
                    rendered_paragraphs(&doc)
                        .iter()
                        .all(|p| !p.contains("DEFINED")),
                    "{safe:?}: ifdef::{flag}[] evaluated true"
                );
            }
        }
    }
}

#[test]
fn issue_1472_document_cannot_unset_active_safe_mode_flag() {
    for safe in ALL_SAFE_MODES {
        let flag = flag_for(safe);
        let mut parser = Parser::default().with_safe_mode(safe);

        let doc = parser.parse(&format!(
            "= Title\n:{flag}!:\n\nifdef::{flag}[]\nDEFINED\nendif::[]\n"
        ));

        assert!(parser.is_attribute_set(flag), "{safe:?}: {flag} was unset");
        assert_eq!(rendered_paragraphs(&doc), vec!["DEFINED"], "{safe:?}");
    }
}

#[test]
fn issue_1472_counter_cannot_define_inactive_safe_mode_flag() {
    for safe in ALL_SAFE_MODES {
        for other in ALL_SAFE_MODES.into_iter().filter(|m| *m != safe) {
            let flag = flag_for(other);

            for directive in ["counter", "counter2"] {
                let mut parser = Parser::default().with_safe_mode(safe);

                let doc = parser.parse(&format!(
                    ":probe: {{{directive}:{flag}}}\n\nifdef::{flag}[]\nDEFINED\nendif::[]\n"
                ));

                assert!(
                    !parser.has_attribute(flag),
                    "{safe:?}: {{{directive}:{flag}}} defined {flag}"
                );

                assert!(
                    rendered_paragraphs(&doc)
                        .iter()
                        .all(|p| !p.contains("DEFINED")),
                    "{safe:?}: ifdef::{flag}[] evaluated true after {{{directive}:{flag}}}"
                );
            }
        }
    }
}

#[test]
fn counter_cannot_enable_allow_uri_read() {
    for safe in ALL_SAFE_MODES {
        for directive in ["counter", "counter2"] {
            let mut parser = uri_parser(safe);

            let doc = parser.parse(&format!(
                ":probe: {{{directive}:allow-uri-read}}\n\ninclude::{URI}[]\n"
            ));

            assert!(
                !parser.is_attribute_set("allow-uri-read"),
                "{safe:?}: {{{directive}:allow-uri-read}} set allow-uri-read"
            );

            let paras = rendered_paragraphs(&doc);
            assert!(
                paras.iter().all(|p| !p.contains(REMOTE_CONTENT)),
                "{safe:?}: URI content was fetched: {paras:?}"
            );
        }
    }
}
