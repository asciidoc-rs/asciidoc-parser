use std::{fmt::Debug, sync::Arc};

use crate::{Parser, document::InterpretedValue, parser::SafeMode};

/// A `DocinfoFileHandler` is responsible for providing the text content of a
/// [docinfo file] when one is requested while resolving a document's docinfo.
///
/// This crate is a parser, not a converter, and never reads from the
/// filesystem itself. A client of [`Parser`] that wants docinfo files to be
/// applied must provide a `DocinfoFileHandler` (analogous to
/// [`IncludeFileHandler`]) that maps a computed docinfo file name to its
/// content. If no handler is provided, no docinfo content is resolved.
///
/// [docinfo file]: https://docs.asciidoctor.org/asciidoc/latest/docinfo/
/// [`Parser`]: crate::Parser
/// [`IncludeFileHandler`]: crate::parser::IncludeFileHandler
///
/// # Thread safety
///
/// Implementations must be [`Send`] and [`Sync`]. Clones of a
/// [`Parser`] share one handler, and a multi-document pipeline
/// may run those clones on several threads at once, so the handler can be
/// called concurrently. Keep any mutable state behind a
/// [`Mutex`](std::sync::Mutex) or atomics. See the "Threads" section of
/// [`Parser`](crate::Parser#threads).
pub trait DocinfoFileHandler: Debug + Send + Sync {
    /// Provide the content of a docinfo file, if available.
    ///
    /// # Parameters
    /// - `context`: Describes the docinfo file being requested — its computed
    ///   name ([`DocinfoContext::file_name`]) and the directory to search
    ///   ([`DocinfoContext::docinfodir`]) — and lets the implementation read
    ///   document attribute values. See [`DocinfoContext`].
    ///
    /// Return the string content of the docinfo file if found. If no file is
    /// found (or it is not readable), return `None`; the requested location's
    /// content simply omits this file.
    ///
    /// # Encoding
    /// If a `Some` result is provided, it is a typical Rust [`String`] and
    /// therefore must be encoded as UTF-8.
    fn resolve_docinfo(&self, context: &DocinfoContext<'_>) -> Option<String>;
}

/// An `Arc<T>` wrapping any `DocinfoFileHandler` (including an unsized
/// `Arc<dyn DocinfoFileHandler>`) is itself a `DocinfoFileHandler`, delegating
/// to the wrapped handler.
///
/// See the analogous impl on
/// [`IncludeFileHandler`](crate::parser::IncludeFileHandler) for why this is
/// useful: it lets a handler already held behind an `Arc` be passed straight to
/// [`Parser::with_docinfo_file_handler`], whose `Sized` bound a trait object
/// cannot otherwise satisfy.
///
/// [`Parser::with_docinfo_file_handler`]: crate::Parser::with_docinfo_file_handler
impl<T: DocinfoFileHandler + ?Sized> DocinfoFileHandler for Arc<T> {
    fn resolve_docinfo(&self, context: &DocinfoContext<'_>) -> Option<String> {
        (**self).resolve_docinfo(context)
    }
}

/// Describes a docinfo file that a [`DocinfoFileHandler`] is asked to
/// resolve, and the document state it is resolved against.
///
/// The parser builds one for each call to
/// [`DocinfoFileHandler::resolve_docinfo`]. It is `non_exhaustive` and read
/// through methods, so that the parser can hand a handler more information in
/// the future without changing the trait's signature.
///
/// The document-attribute lookups mirror the identically-named [`Parser`]
/// methods exactly.
///
/// [`Parser`]: crate::Parser
#[derive(Debug)]
#[non_exhaustive]
pub struct DocinfoContext<'a> {
    docinfodir: Option<&'a str>,
    file_name: &'a str,
    parser: &'a Parser,
}

impl<'a> DocinfoContext<'a> {
    pub(crate) fn new(docinfodir: Option<&'a str>, file_name: &'a str, parser: &'a Parser) -> Self {
        Self {
            docinfodir,
            file_name,
            parser,
        }
    }

    /// The value of the `docinfodir` attribute, if set.
    ///
    /// When `Some`, docinfo files should be resolved relative to this directory
    /// only (a relative value is appended to the document directory; an
    /// absolute value is used as-is). When `None`, the implementation should
    /// resolve relative to the document directory.
    pub fn docinfodir(&self) -> Option<&'a str> {
        self.docinfodir
    }

    /// The computed docinfo file name to resolve, for example
    /// `docinfo-header.html` (shared) or `mydoc-docinfo.html` (private).
    ///
    /// The parser determines this name from the docinfo scope, location, the
    /// document name, and the `outfilesuffix` attribute.
    pub fn file_name(&self) -> &'a str {
        self.file_name
    }

    /// Returns the value of the document attribute named `name`, exactly as
    /// [`Parser::attribute_value`] would answer.
    ///
    /// [`Parser::attribute_value`]: crate::Parser::attribute_value
    pub fn attribute_value<N: AsRef<str>>(&self, name: N) -> InterpretedValue {
        self.parser.attribute_value(name)
    }

    /// Reports whether the document attribute named `name` is present, exactly
    /// as [`Parser::has_attribute`] would answer.
    ///
    /// This is `true` even for an attribute that is present but explicitly
    /// [unset] (`:name!:`); use [`is_attribute_set`](Self::is_attribute_set)
    /// to tell the two apart.
    ///
    /// [unset]: https://docs.asciidoctor.org/asciidoc/latest/attributes/unset-attributes/
    ///
    /// [`Parser::has_attribute`]: crate::Parser::has_attribute
    pub fn has_attribute<N: AsRef<str>>(&self, name: N) -> bool {
        self.parser.has_attribute(name)
    }

    /// Reports whether the document attribute named `name` is set, exactly as
    /// [`Parser::is_attribute_set`] would answer.
    ///
    /// [`Parser::is_attribute_set`]: crate::Parser::is_attribute_set
    pub fn is_attribute_set<N: AsRef<str>>(&self, name: N) -> bool {
        self.parser.is_attribute_set(name)
    }

    /// Returns the safe mode the parse is running under.
    pub fn safe_mode(&self) -> SafeMode {
        self.parser.safe_mode()
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use std::sync::{Arc, Mutex};

    use super::{DocinfoContext, DocinfoFileHandler};
    use crate::{Parser, SafeMode, document::DocinfoLocation};

    // Every accessor on `DocinfoContext` reports the requested file and the
    // document state it is resolved against.
    #[test]
    fn context_describes_the_request_and_the_document_state() {
        #[derive(Debug, Default)]
        struct Recording(Mutex<Vec<String>>);

        impl DocinfoFileHandler for Recording {
            fn resolve_docinfo(&self, context: &DocinfoContext<'_>) -> Option<String> {
                let lines = [
                    format!("file_name={}", context.file_name()),
                    format!("docinfodir={:?}", context.docinfodir()),
                    format!("custom={:?}", context.attribute_value("custom")),
                    format!("has_custom={}", context.has_attribute("custom")),
                    format!("has_missing={}", context.has_attribute("missing")),
                    format!("set_custom={}", context.is_attribute_set("custom")),
                    format!("safe={:?}", context.safe_mode()),
                ];
                self.0.lock().unwrap().extend(lines);
                None
            }
        }

        let handler = Arc::new(Recording::default());

        let _ = Parser::default()
            .with_safe_mode(SafeMode::Server)
            .with_primary_file_name("mydoc.adoc")
            .with_docinfo_file_handler(Arc::clone(&handler))
            .parse("= Doc\n:docinfo: shared-head\n:docinfodir: meta\n:custom: value\n\nBody.")
            .docinfo(DocinfoLocation::Head);

        assert_eq!(
            *handler.0.lock().unwrap(),
            vec![
                "file_name=docinfo.html",
                "docinfodir=Some(\"meta\")",
                "custom=InterpretedValue::Value(\"value\")",
                "has_custom=true",
                "has_missing=false",
                "set_custom=true",
                "safe=Server",
            ]
        );
    }

    // The blanket `impl<T: DocinfoFileHandler + ?Sized> DocinfoFileHandler for
    // Arc<T>` above lets `Arc<dyn DocinfoFileHandler>` be handed straight to
    // `Parser::with_docinfo_file_handler` -- no delegating newtype required.
    #[test]
    fn rc_dyn_docinfo_file_handler_resolves_through_the_parser() {
        #[derive(Debug)]
        struct Fixed;

        impl DocinfoFileHandler for Fixed {
            fn resolve_docinfo(&self, context: &DocinfoContext<'_>) -> Option<String> {
                (context.file_name() == "docinfo.html").then(|| "<meta name=\"via-rc\">".to_owned())
            }
        }

        let handler: Arc<dyn DocinfoFileHandler> = Arc::new(Fixed);

        // Docinfo is resolved below `Secure`; `Server` also exercises the
        // safe-mode lock's own docinfo handling.
        let head = Parser::default()
            .with_safe_mode(SafeMode::Server)
            .with_primary_file_name("mydoc.adoc")
            .with_docinfo_file_handler(handler)
            .parse("= Doc\n:docinfo: shared-head\n\nBody.")
            .docinfo(DocinfoLocation::Head)
            .to_string();

        assert_eq!(head, "<meta name=\"via-rc\">");
    }
}
