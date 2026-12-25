//! The [`Parser`] struct and its related structs allow a caller to configure
//! how AsciiDoc parsing occurs and then to initiate the parsing process.

mod attr_map;
pub(crate) use attr_map::AttrMap;

mod attribute_expansion;
pub(crate) use attribute_expansion::ExpansionCharge;

mod attribute_value;
pub(crate) use attribute_value::AttributeValue;
pub use attribute_value::{IntrinsicAttributeOptions, ModificationContext};

mod built_in_attrs;
pub(crate) use built_in_attrs::{built_in_attr, built_in_attrs_iter, is_character_replacement};

mod docinfo_file_handler;
pub use docinfo_file_handler::{DocinfoContext, DocinfoFileHandler};

mod image_file_handler;
pub use image_file_handler::{ImageContext, ImageFileHandler};

mod include_file_handler;
pub use include_file_handler::{
    IncludeContent, IncludeContext, IncludeFileHandler, IncludeResolution,
};

mod inline_renderer;
pub use inline_renderer::{
    CharacterReplacementType, HtmlInlineRenderer, InlineRenderer, SpecialCharacter,
    XrefRenderParams,
};
pub(crate) use inline_renderer::{
    drop_anchor_tags, has_dangerous_scheme, has_dangerous_self_href, is_uri_ish,
};

mod parser;
pub use parser::Parser;
pub(crate) use parser::{
    CAPTION_NUMBERS, DeferredWarning, LookAheadCheckpoint, TitleReplay, TitleTiming, TitleValues,
    remap_attr_name,
};

mod path_resolver;
pub use path_resolver::{DefaultPathResolver, PathResolver};

mod safe_mode;
pub use safe_mode::SafeMode;

mod svg_file_handler;
pub use svg_file_handler::{SvgContext, SvgFileHandler};

pub(crate) mod preprocessor;

mod render_context;
pub use render_context::RenderContext;
pub(crate) use render_context::{RenderConfig, RenderSnapshot};

mod resolved_attributes;
pub(crate) use resolved_attributes::{ResolvedAttributes, attribute_lookup_name};

mod reference_resolver;
pub(crate) use reference_resolver::ReferenceWarnings;
pub use reference_resolver::{
    CatalogResolver, DerivedReference, ReferenceResolver, ReferenceWarning, ReferenceWarningKind,
    ResolutionContext, ResolvedReference, XrefSignifier, XrefStyle,
};

mod reference_time;
pub use reference_time::ReferenceTime;
pub(crate) use reference_time::{DatetimeContext, DatetimeInputs, is_datetime_attribute};

mod source_map;
pub use source_map::{Fidelity, Origin, SourceLine, SourceMap, Transform};
