//! Runs the preprocessor with an include handler that serves fuzzer-chosen
//! content under a fuzzer-chosen safe mode.
//!
//! Input layout: the first byte picks the safe mode; the rest must be UTF-8
//! and is split on NUL characters. The first piece is the main document; the
//! others are the files an `include::` directive may resolve to. Each target
//! is mapped to one of those files by a hash of its name, so the fuzzer can
//! steer a particular target to a particular file (or to itself, to exercise
//! recursive includes). A file whose content is exactly `!` resolves as not
//! found.
//!
//! The default include depth applies, but the total include budget is
//! lowered to 200 includes and 1 MiB of included content (and the document
//! cannot raise either). The parser's defaults (10000 includes and 64 MiB)
//! bound the expansion too, but a run that spends all of that budget takes
//! long enough to read as a timeout.

#![no_main]

use asciidoc_parser::{
    Parser, SafeMode,
    attributes::Attrlist,
    parser::{IncludeContent, IncludeFileHandler, IncludeResolution, ModificationContext},
};
use libfuzzer_sys::fuzz_target;

#[derive(Debug)]
struct FuzzIncludeHandler {
    files: Vec<String>,
}

impl IncludeFileHandler for FuzzIncludeHandler {
    fn resolve_target<'src>(
        &self,
        _source: Option<&str>,
        target: &str,
        _attrlist: &Attrlist<'src>,
        _parser: &Parser,
    ) -> IncludeResolution {
        if self.files.is_empty() {
            return IncludeResolution::NotFound;
        }

        let hash = target.bytes().fold(0usize, |acc, b| {
            acc.wrapping_mul(31).wrapping_add(b as usize)
        });

        match self.files.get(hash % self.files.len()) {
            Some(file) if file == "!" => IncludeResolution::NotFound,
            Some(file) => IncludeContent::new(file.clone()).into(),
            None => IncludeResolution::NotFound,
        }
    }
}

fuzz_target!(|data: &[u8]| {
    let Some((&mode, rest)) = data.split_first() else {
        return;
    };

    let Ok(text) = std::str::from_utf8(rest) else {
        return;
    };

    let safe_mode = match mode % 4 {
        0 => SafeMode::Unsafe,
        1 => SafeMode::Safe,
        2 => SafeMode::Server,
        _ => SafeMode::Secure,
    };

    let mut pieces = text.split('\0');
    let source = pieces.next().unwrap_or_default();
    let files = pieces.map(str::to_owned).collect();

    let doc = Parser::default()
        .with_intrinsic_attribute("max-include-count", "200", ModificationContext::ApiOnly)
        .with_intrinsic_attribute("max-include-size", "1048576", ModificationContext::ApiOnly)
        .with_safe_mode(safe_mode)
        .with_include_file_handler(FuzzIncludeHandler { files })
        .parse(source);

    for warning in doc.warnings() {
        let _ = format!("{warning:?}");
    }

    let _ = format!("{doc:?}");
});
