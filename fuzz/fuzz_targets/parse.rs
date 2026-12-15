//! Parses arbitrary UTF-8 input with the default parser configuration.

#![no_main]

use asciidoc_parser::Parser;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Ok(source) = std::str::from_utf8(data) else {
        return;
    };

    let doc = Parser::default().parse(source);

    // Drain the warnings so their lazily-built descriptions are exercised.
    for warning in doc.warnings() {
        let _ = format!("{warning:?}");
    }
});
