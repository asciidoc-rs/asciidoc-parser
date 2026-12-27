#![allow(clippy::expect_used)]
#![allow(clippy::indexing_slicing)]
#![allow(clippy::panic)]
#![allow(clippy::unwrap_used)]

mod anchor_cataloging;
mod api_header_attributes;
mod asciidoc_lang;
mod asciidoctor_rb;
pub(crate) mod assert_dom;
mod attribute_expansion_limit;
mod attribute_value_borrowing;
mod attribute_value_references;
mod block_nesting_depth;
mod crlf_line_endings;
mod document_reftext;
mod document_title;
mod dyn_is_block;
mod escaped_bracket;
pub(crate) mod fixtures;
mod hash;
mod inline_anchor_catalog;
mod inline_builder_document_parity;
mod inline_builder_macro_gate;
mod inline_builder_passthrough_record_parity;
mod inline_builder_quotes_candidate_scan;
mod inline_builder_side_effect_parity;
mod inline_builder_trigger_scan;
mod inline_dense_passthroughs;
mod inline_id_registration;
mod inline_nesting_depth;
mod inline_renderer;
mod inline_tree;
pub(crate) mod linear_time;
mod origin;
mod parse_termination;
mod parser_accessors;
pub(crate) mod prelude;
mod receiver_lifetimes;
mod root_document_name_clash;
mod safe_mode_locks;
pub(crate) mod sdd;
mod security;
mod sentinels;
mod table_cell_directive_warnings;
mod title_conversion_order;
mod xref;
mod xref_in_link_text;
