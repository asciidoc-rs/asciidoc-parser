use crate::document::InterpretedValue;

/// Document attributes are used either to configure behavior in the processor
/// or to relay information about the document and its environment.
///
/// Attribute values can be established via the API using the
/// [`Parser::with_intrinsic_attribute()`] or
/// [`Parser::with_intrinsic_attribute_bool()`] functions.
///
/// [`Parser::with_intrinsic_attribute()`]: crate::Parser::with_intrinsic_attribute
/// [`Parser::with_intrinsic_attribute_bool()`]: crate::Parser::with_intrinsic_attribute_bool
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub(crate) struct AttributeValue {
    /// Allowable values for the attribute.
    pub(crate) allowable_value: AllowableValue,

    /// Allowable contexts for modifying the attribute value.
    pub(crate) modification_context: ModificationContext,

    /// Whether a rejected write (a document header or body assignment that
    /// [`modification_context`](Self::modification_context) does not permit) is
    /// silently ignored instead of recording an
    /// [`AttributeValueIsLocked`](crate::warnings::WarningType::AttributeValueIsLocked)
    /// warning.
    ///
    /// This is orthogonal to the scope axis: it does not change *where* the
    /// attribute may be set, only whether a rejected write warns. It exists so
    /// a caller can reproduce Asciidoctor's *silent* safe-mode attribute
    /// restrictions — under `SERVER`/`SECURE`, a document assignment of a
    /// restricted conversion attribute (`backend`, `doctype`, `docinfo`,
    /// `source-highlighter`) is simply dropped, with no diagnostic.
    pub(crate) silent_when_locked: bool,

    /// Current value of the attribute.
    pub(crate) value: InterpretedValue,
}

/// Allowable values for the attribute.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub enum AllowableValue {
    /// Any value is accepted.
    Any,

    /// Indicates the attribute doesn't require an explicit value. The
    /// attribute is simply turned on by being set.
    Empty,

    /// In some cases, an empty value is interpreted by the processor as one of
    /// the allowable non-empty values. This effective value is prefixed with an
    /// equals sign and enclosed in square brackets (e.g., `[=auto]`). An
    /// attribute reference will resolve to an empty value rather than the
    /// effective value.
    Effective(InterpretedValue),

    /// Built-in attributes that are not set may have an implied value. The
    /// implied value is enclosed in parentheses (e.g., (attributes)). An
    /// implied value can't be resolved using an attribute reference.
    Implied(&'static str),
}

/// Allowable context(s) for modification of this attribute value.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum ModificationContext {
    /// Value can only be configured via API.
    ApiOnly,

    /// The attribute must be set or unset by the end of the document header
    /// (i.e., set by the API or in the document header).
    ApiOrHeader,

    /// The attribute was set by API. It can not be overridden in the document
    /// header, but can be set in the document body. Changing the attribute's
    /// value only affects behavior for content that follows the assignment (in
    /// document order).
    ApiOrDocumentBody,

    /// The attribute can be set anywhere in the document. However, changing an
    /// attribute only affects behavior for content that follows the assignment
    /// (in document order).
    Anywhere,
}

/// Options for an intrinsic attribute set via
/// [`Parser::with_intrinsic_attribute()`] or
/// [`Parser::with_intrinsic_attribute_bool()`].
///
/// Most callers only need a [`ModificationContext`], which converts into this
/// type, so a bare context can be passed wherever these options are expected:
///
/// ```
/// use asciidoc_parser::{
///     Parser,
///     parser::{IntrinsicAttributeOptions, ModificationContext},
/// };
///
/// let parser = Parser::default()
///     // Rejected document assignments record a warning.
///     .with_intrinsic_attribute("product", "Widget", ModificationContext::ApiOnly)
///     // Rejected document assignments are dropped without a warning.
///     .with_intrinsic_attribute(
///         "backend",
///         "html5",
///         IntrinsicAttributeOptions::new(ModificationContext::ApiOnly).silent_when_locked(true),
///     );
/// ```
///
/// This struct is `non_exhaustive`: further options may be added as the parser
/// grows. Build it with [`new()`](Self::new) (or from a
/// [`ModificationContext`]) and adjust it with its builder methods.
///
/// [`Parser::with_intrinsic_attribute()`]: crate::Parser::with_intrinsic_attribute
/// [`Parser::with_intrinsic_attribute_bool()`]: crate::Parser::with_intrinsic_attribute_bool
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
#[non_exhaustive]
pub struct IntrinsicAttributeOptions {
    /// Establishes whether the value can be subsequently modified by the
    /// document header and/or in the document body.
    pub modification_context: ModificationContext,

    /// Whether a document header or body assignment that
    /// [`modification_context`](Self::modification_context) does not permit is
    /// dropped *silently*, with no `AttributeValueIsLocked` warning. When
    /// `false` (the default), such an assignment records that warning. Either
    /// way the rejected write leaves the value unchanged.
    ///
    /// This reproduces Asciidoctor's *silent* safe-mode attribute
    /// restrictions: under `SERVER`/`SECURE`, a document assignment of a
    /// restricted conversion attribute (`backend`, `doctype`, `docinfo`,
    /// `source-highlighter`) is simply dropped, with no diagnostic. Seed such
    /// an attribute as a silent [`ApiOnly`](ModificationContext::ApiOnly)
    /// intrinsic to lock it against document assignment without warning.
    pub silent_when_locked: bool,
}

impl IntrinsicAttributeOptions {
    /// Creates options with the given modification context. A rejected
    /// document assignment records a warning (see
    /// [`silent_when_locked()`](Self::silent_when_locked)).
    #[must_use]
    pub const fn new(modification_context: ModificationContext) -> Self {
        Self {
            modification_context,
            silent_when_locked: false,
        }
    }

    /// Sets whether a disallowed document assignment is dropped without a
    /// warning. See the [field](Self#structfield.silent_when_locked) of the
    /// same name.
    #[must_use]
    pub const fn silent_when_locked(mut self, silent_when_locked: bool) -> Self {
        self.silent_when_locked = silent_when_locked;
        self
    }
}

impl From<ModificationContext> for IntrinsicAttributeOptions {
    fn from(modification_context: ModificationContext) -> Self {
        Self::new(modification_context)
    }
}
