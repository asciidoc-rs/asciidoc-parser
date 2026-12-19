use std::{fmt::Debug, sync::Arc};

use crate::{
    document::InterpretedValue,
    parser::{RenderContext, SafeMode},
};

/// An `ImageFileHandler` is responsible for providing the raw bytes of an image
/// file when a referenced image must be embedded directly in the output as a
/// `data:` URI (i.e. when the `data-uri` document attribute is set and the safe
/// mode is below [`SafeMode::Secure`]).
///
/// This crate is a parser, not a converter, and never reads from the filesystem
/// itself. A client of [`Parser`] that wants images embedded as `data:` URIs
/// must provide an `ImageFileHandler` (analogous to [`SvgFileHandler`],
/// [`IncludeFileHandler`], and [`DocinfoFileHandler`]) that maps a resolved
/// image path to its bytes. If no handler is provided (or the handler cannot
/// find the file), the image degrades to an ordinary web path — the same output
/// as when `data-uri` is not set — matching this crate's convention that a
/// missing I/O handler is a silent, graceful degradation.
///
/// [`Parser`]: crate::Parser
/// [`SvgFileHandler`]: crate::parser::SvgFileHandler
/// [`IncludeFileHandler`]: crate::parser::IncludeFileHandler
/// [`DocinfoFileHandler`]: crate::parser::DocinfoFileHandler
///
/// # Thread safety
///
/// Implementations must be [`Send`] and [`Sync`]. Clones of a
/// [`Parser`](crate::Parser) share one handler, and a multi-document pipeline
/// may run those clones on several threads at once, so the handler can be
/// called concurrently. Keep any mutable state behind a
/// [`Mutex`](std::sync::Mutex) or atomics. See the "Threads" section of
/// [`Parser`](crate::Parser#threads).
pub trait ImageFileHandler: Debug + Send + Sync {
    /// Provide the raw bytes of an image file, if available.
    ///
    /// # Parameters
    /// - `context`: Describes the image being embedded — its resolved path
    ///   ([`ImageContext::target`]) — and lets the implementation read document
    ///   attribute values as they stand where the image appears. See
    ///   [`ImageContext`].
    ///
    /// Return the bytes of the image file if found. If no file is found (or it
    /// is not readable), return `None`; the image will then fall back to
    /// rendering an ordinary web path.
    fn resolve_image(&self, context: &ImageContext<'_>) -> Option<Vec<u8>>;
}

/// An `Arc<T>` wrapping any `ImageFileHandler` (including an unsized `Arc<dyn
/// ImageFileHandler>`) is itself an `ImageFileHandler`, delegating to the
/// wrapped handler.
///
/// See the analogous impl on
/// [`IncludeFileHandler`](crate::parser::IncludeFileHandler) for why this is
/// useful: it lets a handler already held behind an `Arc` be passed straight to
/// [`Parser::with_image_file_handler`], whose `Sized` bound a trait object
/// cannot otherwise satisfy.
///
/// [`Parser::with_image_file_handler`]: crate::Parser::with_image_file_handler
impl<T: ImageFileHandler + ?Sized> ImageFileHandler for Arc<T> {
    fn resolve_image(&self, context: &ImageContext<'_>) -> Option<Vec<u8>> {
        (**self).resolve_image(context)
    }
}

/// Describes an image that an [`ImageFileHandler`] is asked to read, and the
/// document state as it stands where the image appears.
///
/// The parser builds one for each call to [`ImageFileHandler::resolve_image`].
/// It is `non_exhaustive` and read through methods, as [`IncludeContext`] and
/// [`DocinfoContext`] are, so that the parser can hand a handler more about the
/// request in the future — the macro's attribute list, or whether the image is
/// inline or block, for example — without changing the trait's signature.
///
/// [`IncludeContext`]: crate::parser::IncludeContext
/// [`DocinfoContext`]: crate::parser::DocinfoContext
#[derive(Debug)]
#[non_exhaustive]
pub struct ImageContext<'a> {
    target: &'a str,
    render_context: &'a RenderContext,
}

impl<'a> ImageContext<'a> {
    /// Describes a request for `target`, under the document state
    /// `render_context` gives.
    ///
    /// The parser builds these itself, but a renderer that resolves asset URIs
    /// on its own — reaching the handler through
    /// [`RenderContext::image_file_handler`] — builds one to call
    /// [`ImageFileHandler::resolve_image`] the way the built-in renderer does.
    /// Anything the parser hands a handler beyond these two in the future will
    /// take a default here, so this constructor keeps its signature.
    #[must_use]
    pub fn new(target: &'a str, render_context: &'a RenderContext) -> Self {
        Self {
            target,
            render_context,
        }
    }

    /// The resolved path to the image file, already prefixed with the value of
    /// the relevant asset-directory attribute (`imagesdir` or `iconsdir`, as
    /// appropriate). This is the same value that would appear in the `src`
    /// attribute of the image were it *not* embedded.
    pub fn target(&self) -> &'a str {
        self.target
    }

    /// Returns the value of the document attribute named `name`, exactly as
    /// [`RenderContext::attribute_value`] answers: as of the point in the
    /// document the image came from.
    pub fn attribute_value<N: AsRef<str>>(&self, name: N) -> InterpretedValue {
        self.render_context.attribute_value(name)
    }

    /// Reports whether the document attribute named `name` is present, exactly
    /// as [`RenderContext::has_attribute`] answers.
    ///
    /// This is `true` even for an attribute that is present but explicitly
    /// [unset] (`:name!:`); use [`is_attribute_set`](Self::is_attribute_set)
    /// to tell the two apart.
    ///
    /// [unset]: https://docs.asciidoctor.org/asciidoc/latest/attributes/unset-attributes/
    pub fn has_attribute<N: AsRef<str>>(&self, name: N) -> bool {
        self.render_context.has_attribute(name)
    }

    /// Reports whether the document attribute named `name` is set, exactly as
    /// [`RenderContext::is_attribute_set`] answers.
    pub fn is_attribute_set<N: AsRef<str>>(&self, name: N) -> bool {
        self.render_context.is_attribute_set(name)
    }

    /// Returns the safe mode the parse ran under.
    pub fn safe_mode(&self) -> SafeMode {
        self.render_context.safe_mode()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::{ImageContext, ImageFileHandler};
    use crate::{
        Parser, SafeMode, parser::ModificationContext, tests::prelude::rendered_paragraphs,
    };

    // The blanket `impl<T: ImageFileHandler + ?Sized> ImageFileHandler for
    // Arc<T>` above lets `Arc<dyn ImageFileHandler>` be handed straight to
    // `Parser::with_image_file_handler` -- no delegating newtype required.
    #[test]
    fn rc_dyn_image_file_handler_resolves_through_the_parser() {
        #[derive(Debug)]
        struct Fixed;

        impl ImageFileHandler for Fixed {
            fn resolve_image(&self, context: &ImageContext<'_>) -> Option<Vec<u8>> {
                (context.target() == "circle.png").then(|| b"fake-bytes".to_vec())
            }
        }

        let handler: Arc<dyn ImageFileHandler> = Arc::new(Fixed);

        // Below `Secure`, with `data-uri` set, the default HTML renderer
        // embeds the image bytes -- read through the registered
        // `ImageFileHandler` -- as a `data:` URI.
        let doc = Parser::default()
            .with_safe_mode(SafeMode::Server)
            .with_intrinsic_attribute_bool("data-uri", true, ModificationContext::Anywhere)
            .with_image_file_handler(handler)
            .parse("image:circle.png[Tiger]");

        let paragraphs = rendered_paragraphs(&doc);
        assert!(
            paragraphs
                .first()
                .is_some_and(|p| p.contains("data:image/png;base64,ZmFrZS1ieXRlcw==")),
            "{paragraphs:?}"
        );
    }

    #[test]
    fn context_reports_the_target_and_the_document_state() {
        use crate::{document::InterpretedValue, parser::ModificationContext};

        let parser = Parser::default()
            .with_safe_mode(SafeMode::Server)
            .with_intrinsic_attribute("imagesdir", "assets", ModificationContext::Anywhere)
            .with_intrinsic_attribute_bool("data-uri", false, ModificationContext::Anywhere);

        let render_context = parser.render_context();
        let context = super::ImageContext::new("assets/diagram.png", &render_context);

        assert_eq!(context.target(), "assets/diagram.png");
        assert_eq!(context.safe_mode(), SafeMode::Server);

        assert_eq!(
            context.attribute_value("imagesdir"),
            InterpretedValue::Value("assets".to_owned())
        );

        // Present but unset reads as present, not set — the same distinction
        // `RenderContext` draws.
        assert!(context.has_attribute("data-uri"));
        assert!(!context.is_attribute_set("data-uri"));
        assert!(context.is_attribute_set("imagesdir"));
        assert!(!context.has_attribute("no-such-attribute"));
    }
}
