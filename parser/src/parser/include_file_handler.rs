use std::{borrow::Cow, fmt::Debug, sync::Arc};

use crate::{Parser, attributes::Attrlist, document::InterpretedValue, parser::SafeMode};

/// An `IncludeFileHandler` is responsible for providing the text content for an
/// `include::` directive when encountered.
///
/// A client of [`Parser`] may provide an `IncludeFileHandler` to customize how
/// include file resolution is handled.
///
/// [`Parser`]: crate::Parser
///
/// # Thread safety
///
/// Implementations must be [`Send`] and [`Sync`]. Clones of a
/// [`Parser`] share one handler, and a multi-document pipeline
/// may run those clones on several threads at once, so the handler can be
/// called concurrently. Keep any mutable state behind a
/// [`Mutex`](std::sync::Mutex) or atomics. See the "Threads" section of
/// [`Parser`](crate::Parser#threads).
///
/// # Example
///
/// A handler that serves include files from an in-memory map. Note that the
/// `include::` directive is disabled under [`SafeMode::Secure`], the default,
/// so the parser must be configured with a less restrictive safe mode for the
/// handler to be consulted at all.
///
/// ```
/// use std::collections::HashMap;
///
/// use asciidoc_parser::{
///     Parser, SafeMode,
///     blocks::{FindBlocks, IsBlock},
///     parser::{IncludeContent, IncludeContext, IncludeFileHandler, IncludeResolution},
///     warnings::WarningKind,
/// };
///
/// #[derive(Debug)]
/// struct InMemoryFiles(HashMap<&'static str, &'static str>);
///
/// impl IncludeFileHandler for InMemoryFiles {
///     fn resolve_target(&self, context: &IncludeContext<'_>) -> IncludeResolution {
///         match self.0.get(context.target()) {
///             Some(text) => IncludeResolution::Found(IncludeContent::new(*text)),
///             None => IncludeResolution::NotFound,
///         }
///     }
/// }
///
/// let files = InMemoryFiles(HashMap::from([("intro.adoc", "Welcome to the *guide*.")]));
///
/// let doc = Parser::default()
///     .with_safe_mode(SafeMode::Safe)
///     .with_include_file_handler(files)
///     .parse("include::intro.adoc[]\n\ninclude::missing.adoc[]\n");
///
/// // The included text is parsed as though it were part of the document.
/// let html: Vec<_> = doc
///     .child_blocks()
///     .filter_map(|b| b.rendered_content())
///     .collect();
/// assert_eq!(html[0], "Welcome to the <strong>guide</strong>.");
///
/// // A target the handler cannot find is reported as a warning.
/// assert!(
///     doc.warnings()
///         .any(|w| matches!(w.kind, WarningKind::IncludeFileNotFound { .. }))
/// );
/// ```
pub trait IncludeFileHandler: Debug + Send + Sync {
    /// Provide the file content for an `include::` directive, if available.
    ///
    /// # Parameters
    /// - `context`: Describes the `include::` directive being resolved — the
    ///   including document's path ([`IncludeContext::source`]), the
    ///   directive's target ([`IncludeContext::target`]) and attributes
    ///   ([`IncludeContext::attrlist`]) — and lets the implementation read
    ///   document attribute values as they stand at the directive. See
    ///   [`IncludeContext`].
    ///
    /// Return the outcome as an [`IncludeResolution`]:
    ///
    /// - [`IncludeResolution::Found`] carries the content of the include file
    ///   (wrapped in [`IncludeContent`]).
    /// - [`IncludeResolution::NotFound`] signals that no such file exists; the
    ///   parser records a [`WarningKind::IncludeFileNotFound`] warning.
    /// - [`IncludeResolution::NotReadable`] signals that the file exists but
    ///   could not be read (for example a permission or other IO error); the
    ///   parser records a [`WarningKind::IncludeFileNotReadable`] warning.
    /// - [`IncludeResolution::NotDecodable`] signals that the file exists and
    ///   was read but is not valid UTF-8 and the handler could not transcode it
    ///   (see the `# Encoding` section); the parser records a
    ///   [`WarningKind::IncludeFileNotDecodable`] warning.
    /// - [`IncludeResolution::TooLarge`] signals that the file is over the
    ///   `max-include-size` limit, so the handler did not read it (see the `#
    ///   Size limit` section); the parser records a
    ///   [`WarningKind::MaxIncludeSizeExceeded`] warning.
    ///
    /// The rendered replacement (`Unresolved directive …`) is identical for
    /// `NotFound`, `NotReadable`, and `NotDecodable`; only the warning differs,
    /// mirroring Asciidoctor's separate `include file not found`, `include file
    /// not readable`, and `invalid byte sequence in UTF-8` messages. For
    /// `TooLarge`, the directive is left in the output as written.
    ///
    /// [`WarningKind::IncludeFileNotFound`]: crate::warnings::WarningKind::IncludeFileNotFound
    /// [`WarningKind::IncludeFileNotReadable`]: crate::warnings::WarningKind::IncludeFileNotReadable
    /// [`WarningKind::IncludeFileNotDecodable`]: crate::warnings::WarningKind::IncludeFileNotDecodable
    /// [`WarningKind::MaxIncludeSizeExceeded`]: crate::warnings::WarningKind::MaxIncludeSizeExceeded
    ///
    /// # Options
    /// With the exception of `encoding` (see below), the implementation should
    /// not attempt to interpret any of the built-in attributes (i.e.
    /// `leveloffset`, `lines`, `tags`, or `indent`). Correct handling of these
    /// attributes will be provided by the parser itself.
    ///
    /// # Size limit
    /// The parser applies the `max-include-size` limit to the content that the
    /// handler returns, so a handler never has to check it. A handler that can
    /// learn the size of a file without reading it may do so to avoid loading
    /// content that the parser would refuse: compare the size with
    /// [`IncludeContext::remaining_include_size`] and return
    /// [`IncludeResolution::TooLarge`] if the file is larger.
    ///
    /// The limit applies to the content that is merged, which can be smaller
    /// than the file. A handler should therefore read the file as usual if the
    /// directive has a `lines`, `tag`, or `tags` attribute. An `indent`
    /// attribute, and the removal of trailing whitespace from each line of an
    /// AsciiDoc file, can also make the content smaller, so a file that is only
    /// slightly over the limit might still have fit.
    ///
    /// # Encoding
    /// The content returned in [`IncludeContent`] is a typical Rust [`String`]
    /// and therefore must be encoded as UTF-8.
    ///
    /// If the implementation is capable of transcoding from other formats, it
    /// may use the `encoding` attribute as a hint of the source format. When it
    /// transcodes the content to UTF-8, it should return the result via
    /// [`IncludeContent::transcoded`] so that the parser knows the requested
    /// encoding was honored and suppresses the non-UTF-8 include-encoding
    /// warning.
    ///
    /// An implementation that only deals in UTF-8 should return its content via
    /// [`IncludeContent::new`] (or the [`From`] conversions). If the directive
    /// requested a non-UTF-8 `encoding`, the parser will emit a non-UTF-8
    /// include-encoding warning in that case.
    ///
    /// If the implementation finds a file that is not encoded in UTF-8 and is
    /// incapable of transcoding it (no `encoding` attribute, or one it does not
    /// support), it should return [`IncludeResolution::NotDecodable`] so the
    /// parser can name the real cause. Asciidoctor treats this condition as
    /// fatal (`invalid byte sequence in UTF-8`); this crate favors recoverable
    /// warnings, so it instead drops the include and records a
    /// [`WarningKind::IncludeFileNotDecodable`] warning.
    ///
    /// [`WarningKind::IncludeFileNotDecodable`]: crate::warnings::WarningKind::IncludeFileNotDecodable
    fn resolve_target(&self, context: &IncludeContext<'_>) -> IncludeResolution;
}

/// An `Arc<T>` wrapping any `IncludeFileHandler` (including an unsized
/// `Arc<dyn IncludeFileHandler>`) is itself an `IncludeFileHandler`, delegating
/// to the wrapped handler.
///
/// This lets a caller who already holds a handler behind an `Arc` — for example
/// to share one handler across several [`Parser`]s, or to store it as a trait
/// object alongside other state — hand that `Arc` straight to
/// [`Parser::with_include_file_handler`] without writing a delegating newtype
/// first, since [`Parser::with_include_file_handler`] requires a `Sized`
/// argument and there is otherwise no way to satisfy that bound with a trait
/// object.
///
/// [`Parser::with_include_file_handler`]: crate::Parser::with_include_file_handler
impl<T: IncludeFileHandler + ?Sized> IncludeFileHandler for Arc<T> {
    fn resolve_target(&self, context: &IncludeContext<'_>) -> IncludeResolution {
        (**self).resolve_target(context)
    }
}

/// Describes an `include::` directive that an [`IncludeFileHandler`] is asked
/// to resolve, and the document state as it stands at that directive.
///
/// The parser builds one for each call to
/// [`IncludeFileHandler::resolve_target`]. It is `non_exhaustive` and read
/// through methods, so that the parser can hand a handler more information in
/// the future without changing the trait's signature.
///
/// The document-attribute lookups mirror the identically-named [`Parser`]
/// methods exactly, answering as the parser would at the point in the document
/// where the directive appears (an attribute entry *after* the directive is
/// not yet in effect).
///
/// [`Parser`]: crate::Parser
#[derive(Debug)]
#[non_exhaustive]
pub struct IncludeContext<'a> {
    source: Option<&'a str>,
    source_is_included: bool,
    target: &'a str,
    attrlist: &'a Attrlist<'a>,
    remaining_include_size: Option<usize>,
    parser: &'a Parser,
}

impl<'a> IncludeContext<'a> {
    pub(crate) fn new(
        source: Option<&'a str>,
        source_is_included: bool,
        target: &'a str,
        attrlist: &'a Attrlist<'a>,
        remaining_include_size: Option<usize>,
        parser: &'a Parser,
    ) -> Self {
        Self {
            source,
            source_is_included,
            target,
            attrlist,
            remaining_include_size,
            parser,
        }
    }

    /// The path to the document that is including the file.
    ///
    /// A root document may be signaled via `None` depending on how the parser
    /// was invoked (see [`Parser::with_primary_file_name`]). This path should
    /// be considered when resolving relative paths.
    ///
    /// An included file can have the same path as the root document. Use
    /// [`source_is_included`](Self::source_is_included) to tell them apart.
    ///
    /// [`Parser::with_primary_file_name`]: crate::Parser::with_primary_file_name
    pub fn source(&self) -> Option<&'a str> {
        self.source
    }

    /// Reports whether the document that is including the file (see
    /// [`source`](Self::source)) is itself an included file (`true`), or is the
    /// root document (`false`).
    pub fn source_is_included(&self) -> bool {
        self.source_is_included
    }

    /// The path to the file, as provided in the `include::` directive (after
    /// attribute references in it have been replaced).
    pub fn target(&self) -> &'a str {
        self.target
    }

    /// Any attributes specified on the `include::` directive.
    pub fn attrlist(&self) -> &'a Attrlist<'a> {
        self.attrlist
    }

    /// The number of bytes of included content that the document can still
    /// merge before it exceeds the `max-include-size` limit, or `None` if there
    /// is no limit.
    ///
    /// The limit covers all of the includes in a document together, so this
    /// becomes smaller as includes are merged. A handler can compare it with
    /// the size of a file to decide whether to return
    /// [`IncludeResolution::TooLarge`] instead of reading the file. See the
    /// `# Size limit` section of [`IncludeFileHandler::resolve_target`].
    pub fn remaining_include_size(&self) -> Option<usize> {
        self.remaining_include_size
    }

    /// Returns the value of the document attribute named `name`, exactly as
    /// [`Parser::attribute_value`] would answer at the directive.
    ///
    /// [`Parser::attribute_value`]: crate::Parser::attribute_value
    pub fn attribute_value(&self, name: &str) -> Cow<'_, InterpretedValue> {
        self.parser.attribute_value(name)
    }

    /// Reports whether the document attribute named `name` is present, exactly
    /// as [`Parser::has_attribute`] would answer at the directive.
    ///
    /// This is `true` even for an attribute that is present but explicitly
    /// [unset] (`:name!:`); use [`is_attribute_set`](Self::is_attribute_set)
    /// to tell the two apart.
    ///
    /// [unset]: https://docs.asciidoctor.org/asciidoc/latest/attributes/unset-attributes/
    ///
    /// [`Parser::has_attribute`]: crate::Parser::has_attribute
    pub fn has_attribute(&self, name: &str) -> bool {
        self.parser.has_attribute(name)
    }

    /// Reports whether the document attribute named `name` is set, exactly as
    /// [`Parser::is_attribute_set`] would answer at the directive.
    ///
    /// [`Parser::is_attribute_set`]: crate::Parser::is_attribute_set
    pub fn is_attribute_set(&self, name: &str) -> bool {
        self.parser.is_attribute_set(name)
    }

    /// Returns the safe mode the parse is running under.
    pub fn safe_mode(&self) -> SafeMode {
        self.parser.safe_mode()
    }
}

/// The outcome of an [`IncludeFileHandler::resolve_target`] call: either the
/// resolved content, or the reason resolution failed.
///
/// The failure reasons map to distinct warnings — mirroring Asciidoctor, which
/// distinguishes a missing include file (`include file not found`) from one
/// that is present but unreadable (`include file not readable`) or present but
/// not valid UTF-8 (`invalid byte sequence in UTF-8`).
///
/// This enum is `non_exhaustive`: future resolution reasons may be recognized
/// as the parser grows, so a host matching on it needs a catch-all arm. New
/// variants can still be returned by an [`IncludeFileHandler`] implementation.
#[derive(Clone, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum IncludeResolution {
    /// The include file was resolved; its content is carried here.
    Found(IncludeContent),

    /// No file could be found for the directive's target. The parser records a
    /// [`WarningKind::IncludeFileNotFound`] warning.
    ///
    /// There is no warning for a target that begins with a scheme (such as
    /// `partial:intro.adoc`) unless the `allow-uri-read` attribute is set:
    /// Asciidoctor takes it for a URI, so the parser replaces the directive
    /// with a link to the target.
    ///
    /// For any reason but `TooLarge`, a directive marked
    /// `opts=optional` is dropped instead, and the parser records a diagnostic
    /// of [`WarningSeverity::Info`], such as
    /// [`WarningKind::OptionalIncludeFileNotFound`].
    ///
    /// [`WarningSeverity::Info`]: crate::warnings::WarningSeverity::Info
    /// [`WarningKind::OptionalIncludeFileNotFound`]: crate::warnings::WarningKind::OptionalIncludeFileNotFound
    /// [`WarningKind::IncludeFileNotFound`]: crate::warnings::WarningKind::IncludeFileNotFound
    NotFound,

    /// A file was found for the directive's target but could not be read (for
    /// example a permission or other IO error). The parser records a
    /// [`WarningKind::IncludeFileNotReadable`] warning.
    ///
    /// [`WarningKind::IncludeFileNotReadable`]: crate::warnings::WarningKind::IncludeFileNotReadable
    NotReadable,

    /// A file was found and read for the directive's target but is not valid
    /// UTF-8, and the handler was unable to transcode it (no `encoding`
    /// attribute, or one it does not support). The parser records a
    /// [`WarningKind::IncludeFileNotDecodable`] warning.
    ///
    /// See the `# Encoding` section of [`IncludeFileHandler::resolve_target`]
    /// for how a handler that *can* transcode should instead return
    /// [`IncludeContent::transcoded`].
    ///
    /// [`WarningKind::IncludeFileNotDecodable`]: crate::warnings::WarningKind::IncludeFileNotDecodable
    NotDecodable,

    /// A file was found for the directive's target, but it is larger than the
    /// document's `max-include-size` limit still allows (see
    /// [`IncludeContext::remaining_include_size`]), so the handler did not read
    /// it.
    ///
    /// The parser does what it does when content that a handler returns exceeds
    /// the limit: it leaves the directive in the output as written, records a
    /// [`WarningKind::MaxIncludeSizeExceeded`] warning, and expands no further
    /// include directive in the document.
    ///
    /// See the `# Size limit` section of [`IncludeFileHandler::resolve_target`]
    /// for when to return this. If the document has no `max-include-size`
    /// limit, there is no limit to report, and the parser treats this as
    /// [`NotReadable`](Self::NotReadable).
    ///
    /// [`WarningKind::MaxIncludeSizeExceeded`]: crate::warnings::WarningKind::MaxIncludeSizeExceeded
    TooLarge,
}

impl From<IncludeContent> for IncludeResolution {
    fn from(content: IncludeContent) -> Self {
        IncludeResolution::Found(content)
    }
}

/// The content returned by an [`IncludeFileHandler`] for an `include::`
/// directive, together with the metadata the parser needs to finish processing
/// the include.
///
/// Construct one via [`IncludeContent::new`] for UTF-8 content that was read
/// without interpreting the `encoding` attribute, or via
/// [`IncludeContent::transcoded`] for content the handler transcoded to UTF-8
/// while honoring a requested `encoding`. See the `# Encoding` section of
/// [`IncludeFileHandler::resolve_target`] for details.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct IncludeContent {
    content: String,
    encoding_handled: bool,
}

impl IncludeContent {
    /// UTF-8 content that was read **without** interpreting the `encoding`
    /// attribute.
    ///
    /// If the `include::` directive requested a non-UTF-8 `encoding`, the
    /// parser will emit a non-UTF-8 include-encoding warning. This is the
    /// appropriate constructor for a handler that only deals in UTF-8.
    pub fn new(content: impl Into<String>) -> Self {
        Self {
            content: content.into(),
            encoding_handled: false,
        }
    }

    /// Content that the handler transcoded to UTF-8 while honoring the
    /// requested `encoding` attribute.
    ///
    /// The parser will **not** emit a non-UTF-8 include-encoding warning for
    /// content returned this way, since the handler has already reencoded it.
    pub fn transcoded(content: impl Into<String>) -> Self {
        Self {
            content: content.into(),
            encoding_handled: true,
        }
    }

    /// Returns the UTF-8 content of the include.
    pub fn content(&self) -> &str {
        &self.content
    }

    /// Returns `true` if the handler honored the requested `encoding` attribute
    /// (i.e. the content was created via [`IncludeContent::transcoded`]).
    pub fn encoding_handled(&self) -> bool {
        self.encoding_handled
    }

    /// Consumes the `IncludeContent`, returning the owned UTF-8 content.
    pub fn into_content(self) -> String {
        self.content
    }
}

impl From<String> for IncludeContent {
    fn from(content: String) -> Self {
        Self::new(content)
    }
}

impl From<&str> for IncludeContent {
    fn from(content: &str) -> Self {
        Self::new(content)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use std::sync::{Arc, Mutex};

    use super::{IncludeContent, IncludeContext, IncludeFileHandler, IncludeResolution};
    use crate::{Parser, SafeMode, tests::prelude::rendered_paragraphs};

    #[test]
    fn resolution_from_include_content_is_found() {
        let content = IncludeContent::new("Content.");
        let resolution: IncludeResolution = content.clone().into();
        assert_eq!(resolution, IncludeResolution::Found(content));
    }

    #[test]
    fn new_does_not_mark_encoding_handled() {
        let content = IncludeContent::new("Content.");
        assert_eq!(content.content(), "Content.");
        assert!(!content.encoding_handled());
        assert_eq!(content.into_content(), "Content.".to_owned());
    }

    #[test]
    fn transcoded_marks_encoding_handled() {
        let content = IncludeContent::transcoded("Résumé.");
        assert_eq!(content.content(), "Résumé.");
        assert!(content.encoding_handled());
        assert_eq!(content.into_content(), "Résumé.".to_owned());
    }

    #[test]
    fn from_string_and_str_do_not_mark_encoding_handled() {
        let from_string = IncludeContent::from("Content.".to_owned());
        assert_eq!(from_string, IncludeContent::new("Content."));
        assert!(!from_string.encoding_handled());

        let from_str: IncludeContent = "Content.".into();
        assert_eq!(from_str, IncludeContent::new("Content."));
        assert!(!from_str.encoding_handled());
    }

    // Every accessor on `IncludeContext` reports what the parser knows at the
    // directive: the directive's own parts, and the document attributes as
    // they stand there (an entry below the directive is not yet in effect).
    #[test]
    fn context_describes_the_directive_and_the_document_state_at_it() {
        #[derive(Debug, Default)]
        struct Recording(Mutex<Vec<String>>);

        impl IncludeFileHandler for Recording {
            fn resolve_target(&self, context: &IncludeContext<'_>) -> IncludeResolution {
                let lines = [
                    format!("source={:?}", context.source()),
                    format!("target={}", context.target()),
                    format!(
                        "lines={:?}",
                        context
                            .attrlist()
                            .named_attribute("lines")
                            .map(|a| a.value().to_owned())
                    ),
                    format!("before={:?}", context.attribute_value("before")),
                    format!("after={:?}", context.attribute_value("after")),
                    format!("has_before={}", context.has_attribute("before")),
                    format!("has_after={}", context.has_attribute("after")),
                    format!("has_unset={}", context.has_attribute("unset-me")),
                    format!("set_unset={}", context.is_attribute_set("unset-me")),
                    format!("set_before={}", context.is_attribute_set("before")),
                    format!("safe={:?}", context.safe_mode()),
                    format!("remaining={:?}", context.remaining_include_size()),
                ];
                self.0.lock().unwrap().extend(lines);
                IncludeResolution::Found(IncludeContent::new("Included."))
            }
        }

        let handler = Arc::new(Recording::default());

        let _ = Parser::default()
            .with_safe_mode(SafeMode::Server)
            .with_primary_file_name("dir/main.adoc")
            .with_include_file_handler(Arc::clone(&handler))
            .parse(
                ":before: yes\n:unset-me!:\n\ninclude::{before}-part.adoc[lines=1]\n\n:after: later\n",
            );

        assert_eq!(
            *handler.0.lock().unwrap(),
            vec![
                "source=Some(\"dir/main.adoc\")",
                "target=yes-part.adoc",
                "lines=Some(\"1\")",
                "before=InterpretedValue::Value(\"yes\")",
                "after=InterpretedValue::Unset",
                "has_before=true",
                "has_after=false",
                "has_unset=true",
                "set_unset=false",
                "set_before=true",
                "safe=Server",
                "remaining=Some(67108864)",
            ]
        );
    }

    // The blanket `impl<T: IncludeFileHandler + ?Sized> IncludeFileHandler for
    // Arc<T>` above lets `Arc<dyn IncludeFileHandler>` be handed straight to
    // `Parser::with_include_file_handler` -- no delegating newtype required.
    #[test]
    fn rc_dyn_include_file_handler_resolves_through_the_parser() {
        #[derive(Debug)]
        struct Fixed;

        impl IncludeFileHandler for Fixed {
            fn resolve_target(&self, _context: &IncludeContext<'_>) -> IncludeResolution {
                IncludeResolution::Found(IncludeContent::new(
                    "Included via an Arc-wrapped trait object.",
                ))
            }
        }

        let handler: Arc<dyn IncludeFileHandler> = Arc::new(Fixed);

        let doc = Parser::default()
            .with_safe_mode(SafeMode::Unsafe)
            .with_include_file_handler(handler)
            .parse("include::anything.adoc[]");

        assert_eq!(
            rendered_paragraphs(&doc),
            vec!["Included via an Arc-wrapped trait object.".to_string()]
        );
    }
}
