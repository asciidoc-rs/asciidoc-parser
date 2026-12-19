use crate::{HasSpan, Span, strings::CowStr};

/// A UI macro: `kbd:`, `btn:`, or `menu:`.
///
/// Every text this node carries — a keyboard macro's keys, a button's label, a
/// menu's name, submenu path, and item — is held in **already-substituted**
/// form, i.e. with special characters escaped (`kbd:[Ctrl&C]`'s single key is
/// `Ctrl&amp;C`) and author-written entities kept as written. That is the form
/// the renderer emits verbatim; it is not the *logical* text a
/// [`Text`](super::InlineNode::Text) node holds, which the fold escapes. An
/// [`IndexTerm`](super::IndexTerm)'s `terms` use the same contract.
#[derive(Clone, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub struct Ui<'src> {
    /// Which UI macro this is, with its parsed contents.
    pub kind: UiKind<'src>,

    /// The source location of the whole UI macro.
    pub location: Span<'src>,
}

impl<'src> HasSpan<'src> for Ui<'src> {
    fn span(&self) -> Span<'src> {
        self.location
    }
}

/// The kind of a [`Ui`] macro, with its parsed contents.
///
/// This enum is `non_exhaustive`: further UI macro kinds may be recognized as
/// the parser grows, so a host matching on it needs a catch-all arm. The
/// [`Menu`](Self::Menu) variant is `non_exhaustive` too, so a pattern outside
/// this crate that destructures it ends with `..`.
#[derive(Clone, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum UiKind<'src> {
    /// A keyboard macro (`kbd:[Ctrl+T]`), holding one or more keys.
    Keyboard(Vec<CowStr<'src>>),

    /// A button macro (`btn:[Save]`), holding the button label.
    Button(CowStr<'src>),

    /// A menu macro (`menu:File[Save As]`).
    #[non_exhaustive]
    Menu {
        /// The top-level menu name.
        menu: CowStr<'src>,

        /// Zero or more intermediate submenu names, outermost first.
        submenus: Vec<CowStr<'src>>,

        /// The final menu item, or `None` for a bare menu reference.
        item: Option<CowStr<'src>>,
    },
}
