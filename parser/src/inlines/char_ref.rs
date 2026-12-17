use crate::strings::CowStr;

/// The logical payload of an [`InlineNode::CharRef`]: a character reference or
/// typographic replacement whose concrete output entity is chosen by the fold
/// (the renderer), not stored in the tree.
///
/// [`InlineNode::CharRef`]: super::InlineNode::CharRef
///
/// This enum is `non_exhaustive`: further character reference forms may be
/// recognized as the parser grows, so a host matching on it needs a catch-all
/// arm.
#[derive(Clone, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum CharRef<'src> {
    /// A special character that the HTML fold escapes (`<` → `&lt;`, `>` →
    /// `&gt;`, `&` → `&amp;`).
    Special(char),

    /// A replacement whose logical value is one or more characters — for
    /// example `(C)` → `©`, `--` → an em dash, or `...` → an ellipsis. The
    /// stored string is the logical character(s); the fold decides how to
    /// encode them.
    Replacement(&'static str),

    /// An explicit numeric or named entity written by the author (for example
    /// `&#8217;` or `&hellip;`), carried through as written.
    Entity(CowStr<'src>),
}
