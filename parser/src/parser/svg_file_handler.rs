use std::{borrow::Cow, fmt::Debug, sync::Arc};

use crate::{
    document::InterpretedValue,
    parser::{RenderContext, SafeMode},
};

/// An `SvgFileHandler` is responsible for providing the raw contents of an SVG
/// file when an inline image macro requests that the SVG be embedded directly
/// in the output (`image:target.svg[opts=inline]`).
///
/// This crate is a parser, not a converter, and never reads from the
/// filesystem itself. A client of [`Parser`] that wants inline SVG images to be
/// embedded must provide an `SvgFileHandler` (analogous to
/// [`IncludeFileHandler`] and [`DocinfoFileHandler`]) that maps a resolved
/// image path to its content. If no handler is provided (or the handler cannot
/// find the file), the inline SVG image degrades to a `<span class="alt">`
/// element containing the alt text, matching Ruby Asciidoctor's behavior when
/// the SVG contents can't be read.
///
/// [`Parser`]: crate::Parser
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
pub trait SvgFileHandler: Debug + Send + Sync {
    /// Provide the raw contents of an SVG file, if available.
    ///
    /// # Parameters
    /// - `context`: Describes the SVG image being embedded — its resolved path
    ///   ([`SvgContext::target`]) — and lets the implementation read document
    ///   attribute values as they stand where the image appears. See
    ///   [`SvgContext`].
    ///
    /// Return the string content of the SVG file if found. If no file is found
    /// (or it is not readable), return `None`; the inline image will then fall
    /// back to rendering its alt text.
    ///
    /// # Encoding
    /// If a `Some` result is provided, it is a typical Rust [`String`] and
    /// therefore must be encoded as UTF-8.
    fn resolve_svg(&self, context: &SvgContext<'_>) -> Option<String>;
}

/// An `Arc<T>` wrapping any `SvgFileHandler` (including an unsized `Arc<dyn
/// SvgFileHandler>`) is itself an `SvgFileHandler`, delegating to the wrapped
/// handler.
///
/// See the analogous impl on
/// [`IncludeFileHandler`](crate::parser::IncludeFileHandler) for why this is
/// useful: it lets a handler already held behind an `Arc` be passed straight to
/// [`Parser::with_svg_file_handler`], whose `Sized` bound a trait object
/// cannot otherwise satisfy.
///
/// [`Parser::with_svg_file_handler`]: crate::Parser::with_svg_file_handler
impl<T: SvgFileHandler + ?Sized> SvgFileHandler for Arc<T> {
    fn resolve_svg(&self, context: &SvgContext<'_>) -> Option<String> {
        (**self).resolve_svg(context)
    }
}

/// Describes an SVG image that an [`SvgFileHandler`] is asked to read, and the
/// document state as it stands where the SVG image appears.
///
/// The parser builds one for each call to [`SvgFileHandler::resolve_svg`]. It
/// is `non_exhaustive` and read through methods, as [`IncludeContext`] and
/// [`DocinfoContext`] are, so that the parser can hand a handler more about the
/// request in the future — the macro's attribute list, or whether the image is
/// inline or block, for example — without changing the trait's signature.
///
/// [`IncludeContext`]: crate::parser::IncludeContext
/// [`DocinfoContext`]: crate::parser::DocinfoContext
#[derive(Debug)]
#[non_exhaustive]
pub struct SvgContext<'a> {
    target: &'a str,
    render_context: &'a RenderContext,
}

impl<'a> SvgContext<'a> {
    /// Describes a request for `target`, under the document state
    /// `render_context` gives.
    ///
    /// The parser builds these itself, but a renderer that resolves asset URIs
    /// on its own — reaching the handler through
    /// [`RenderContext::svg_file_handler`] — builds one to call
    /// [`SvgFileHandler::resolve_svg`] the way the built-in renderer does.
    /// Anything the parser hands a handler beyond these two in the future will
    /// take a default here, so this constructor keeps its signature.
    #[must_use]
    pub fn new(target: &'a str, render_context: &'a RenderContext) -> Self {
        Self {
            target,
            render_context,
        }
    }

    /// The resolved path to the SVG file, already prefixed with the value of
    /// the `imagesdir` attribute (if any). This is the same value that would
    /// appear in the `src` attribute of a non-inline image when `data-uri` is
    /// not set. It is never a `data:` URI that the parser made from the image.
    pub fn target(&self) -> &'a str {
        self.target
    }

    /// Returns the value of the document attribute named `name`, exactly as
    /// [`RenderContext::attribute_value`] answers: as of the point in the
    /// document the SVG image came from.
    pub fn attribute_value(&self, name: &str) -> Cow<'_, InterpretedValue> {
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
    pub fn has_attribute(&self, name: &str) -> bool {
        self.render_context.has_attribute(name)
    }

    /// Reports whether the document attribute named `name` is set, exactly as
    /// [`RenderContext::is_attribute_set`] answers.
    pub fn is_attribute_set(&self, name: &str) -> bool {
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

    use super::{SvgContext, SvgFileHandler};
    use crate::{Parser, SafeMode, tests::prelude::rendered_paragraphs};

    const SAMPLE_SVG: &str = concat!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 500 500\">",
        "<circle cx=\"250\" cy=\"250\" r=\"200\"/></svg>",
    );

    // The blanket `impl<T: SvgFileHandler + ?Sized> SvgFileHandler for Arc<T>`
    // above lets `Arc<dyn SvgFileHandler>` be handed straight to
    // `Parser::with_svg_file_handler` -- no delegating newtype required.
    #[test]
    fn rc_dyn_svg_file_handler_resolves_through_the_parser() {
        #[derive(Debug)]
        struct Fixed;

        impl SvgFileHandler for Fixed {
            fn resolve_svg(&self, context: &SvgContext<'_>) -> Option<String> {
                (context.target() == "sample.svg").then(|| SAMPLE_SVG.to_owned())
            }
        }

        let handler: Arc<dyn SvgFileHandler> = Arc::new(Fixed);

        let doc = Parser::default()
            .with_safe_mode(SafeMode::Server)
            .with_svg_file_handler(handler)
            .parse("image:sample.svg[opts=inline]");

        let paragraphs = rendered_paragraphs(&doc);
        assert!(
            paragraphs
                .first()
                .is_some_and(|p| p.contains("<circle cx=\"250\" cy=\"250\" r=\"200\"/>")),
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
        let context = super::SvgContext::new("assets/diagram.svg", &render_context);

        assert_eq!(context.target(), "assets/diagram.svg");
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
