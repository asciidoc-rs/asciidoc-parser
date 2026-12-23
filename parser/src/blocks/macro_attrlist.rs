//! Merging of the two attribute lists that a block macro can have: the one on
//! the line above it and the one inside its own brackets.
//!
//! Asciidoctor merges the macro's attributes into the block's last, so a named
//! attribute in the brackets replaces the one above it. These functions give
//! the attributes for which that is not a plain lookup.

use crate::attributes::Attrlist;

/// Returns the roles of a block macro.
///
/// A `role=` inside the macro (even an empty one) replaces every role from the
/// attribute list above it, shorthand roles included.
pub(crate) fn merged_roles<'a>(
    block_attrlist: Option<&'a Attrlist<'_>>,
    macro_attrlist: &'a Attrlist<'_>,
) -> Vec<&'a str> {
    if macro_attrlist.named_attribute("role").is_some() {
        macro_attrlist.block_roles()
    } else {
        block_attrlist
            .map(Attrlist::block_roles)
            .unwrap_or_default()
    }
}

/// Returns the options of a block macro.
///
/// Unlike a role, each option is an attribute of its own in Asciidoctor
/// (`loop-option`), so the options of the two lists accumulate. One that both
/// lists name is reported once.
pub(crate) fn merged_options<'a>(
    block_attrlist: Option<&'a Attrlist<'_>>,
    macro_attrlist: &'a Attrlist<'_>,
) -> Vec<&'a str> {
    let mut options = block_attrlist.map(Attrlist::options).unwrap_or_default();

    for option in macro_attrlist.options() {
        if !options.contains(&option) {
            options.push(option);
        }
    }

    options
}

/// Returns `true` if either attribute list of a block macro has the option
/// `name`.
pub(crate) fn merged_has_option(
    block_attrlist: Option<&Attrlist<'_>>,
    macro_attrlist: &Attrlist<'_>,
    name: &str,
) -> bool {
    macro_attrlist.has_option(name)
        || block_attrlist.is_some_and(|attrlist| attrlist.has_option(name))
}
