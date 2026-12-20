use std::hash::{Hash, Hasher};

use crate::{Span, attributes::Attrlist, blocks::metadata::BlockMetadata, content::Content};

/// The optional metadata a block can carry: its title, caption and number, its
/// anchor and the anchor's reference text, and its block attribute list.
///
/// Nearly every block type can carry all of these, and nearly every block in a
/// real document carries **none** of them. Held inline as seven `Option`s, they
/// cost about 400 bytes in every block, and because [`Block`] is an enum over
/// the block types, in every element of every `Vec<Block>` in the tree. This
/// holds them behind a single pointer that is null when the block has none of
/// them, so a plain paragraph or list item pays 8 bytes for them instead.
///
/// Equality and hashing see only the values, so a block that holds an empty
/// allocation (which the constructors avoid, but a caller could reach by
/// clearing every field) is still equal to one that holds none.
///
/// [`Block`]: crate::blocks::Block
#[derive(Clone, Default)]
pub(crate) struct CommonMetadata<'src>(Option<Box<Fields<'src>>>);

#[derive(Clone, Debug, Default, Eq, Hash, PartialEq)]
struct Fields<'src> {
    title_source: Option<Span<'src>>,
    title: Option<Content<'src>>,
    caption: Option<String>,
    number: Option<usize>,
    anchor: Option<Span<'src>>,
    anchor_reftext: Option<Span<'src>>,
    attrlist: Option<Attrlist<'src>>,
}

impl Fields<'_> {
    fn is_empty(&self) -> bool {
        self.title_source.is_none()
            && self.title.is_none()
            && self.caption.is_none()
            && self.number.is_none()
            && self.anchor.is_none()
            && self.anchor_reftext.is_none()
            && self.attrlist.is_none()
    }
}

impl<'src> CommonMetadata<'src> {
    /// Takes a block's title, anchor, reference text and attribute list from
    /// the metadata lines parsed ahead of it. The block has no caption or
    /// number; see [`with_caption`](Self::with_caption) to add them.
    pub(crate) fn from_metadata(metadata: &BlockMetadata<'src>) -> Self {
        Self::from_fields(Fields {
            title_source: metadata.title_source,
            title: metadata.title.clone(),
            caption: None,
            number: None,
            anchor: metadata.anchor,
            anchor_reftext: metadata.anchor_reftext,
            attrlist: metadata.attrlist.clone(),
        })
    }

    /// Builds the metadata from its individual values.
    pub(crate) fn new(
        title_source: Option<Span<'src>>,
        title: Option<Content<'src>>,
        anchor: Option<Span<'src>>,
        anchor_reftext: Option<Span<'src>>,
        attrlist: Option<Attrlist<'src>>,
    ) -> Self {
        Self::from_fields(Fields {
            title_source,
            title,
            caption: None,
            number: None,
            anchor,
            anchor_reftext,
            attrlist,
        })
    }

    /// Returns this metadata with its attribute list, if it has one, replaced
    /// by `f` applied to it.
    pub(crate) fn map_attrlist(mut self, f: impl FnOnce(Attrlist<'src>) -> Attrlist<'src>) -> Self {
        if let Some(fields) = self.0.as_deref_mut()
            && let Some(attrlist) = fields.attrlist.take()
        {
            fields.attrlist = Some(f(attrlist));
        }
        self
    }

    /// Returns this metadata with its title replaced by `title`, which has no
    /// `.Title` source line.
    pub(crate) fn with_title(mut self, title: Content<'src>) -> Self {
        match self.0.as_deref_mut() {
            Some(fields) => {
                fields.title_source = None;
                fields.title = Some(title);
            }
            None => {
                self.0 = Some(Box::new(Fields {
                    title: Some(title),
                    ..Fields::default()
                }));
            }
        }
        self
    }

    /// Returns this metadata with its caption and number replaced.
    pub(crate) fn with_caption(mut self, caption: Option<String>, number: Option<usize>) -> Self {
        self.set_caption(caption, number);
        self
    }

    /// Replaces the caption and number.
    pub(crate) fn set_caption(&mut self, caption: Option<String>, number: Option<usize>) {
        if let Some(fields) = self.0.as_deref_mut() {
            fields.caption = caption;
            fields.number = number;
        } else if caption.is_some() || number.is_some() {
            self.0 = Some(Box::new(Fields {
                caption,
                number,
                ..Fields::default()
            }));
        }
    }

    fn from_fields(fields: Fields<'src>) -> Self {
        if fields.is_empty() {
            Self(None)
        } else {
            Self(Some(Box::new(fields)))
        }
    }

    pub(crate) fn title_source(&self) -> Option<Span<'src>> {
        self.0.as_ref().and_then(|f| f.title_source)
    }

    pub(crate) fn title(&self) -> Option<&Content<'src>> {
        self.0.as_ref().and_then(|f| f.title.as_ref())
    }

    pub(crate) fn title_mut(&mut self) -> Option<&mut Content<'src>> {
        self.0.as_mut().and_then(|f| f.title.as_mut())
    }

    pub(crate) fn caption(&self) -> Option<&str> {
        self.0.as_ref().and_then(|f| f.caption.as_deref())
    }

    pub(crate) fn number(&self) -> Option<usize> {
        self.0.as_ref().and_then(|f| f.number)
    }

    pub(crate) fn anchor(&self) -> Option<Span<'src>> {
        self.0.as_ref().and_then(|f| f.anchor)
    }

    pub(crate) fn anchor_reftext(&self) -> Option<Span<'src>> {
        self.0.as_ref().and_then(|f| f.anchor_reftext)
    }

    pub(crate) fn attrlist(&self) -> Option<&Attrlist<'src>> {
        self.0.as_ref().and_then(|f| f.attrlist.as_ref())
    }

    /// The fields, or `None` if they are all empty.
    fn non_empty(&self) -> Option<&Fields<'src>> {
        self.0.as_deref().filter(|f| !f.is_empty())
    }
}

impl PartialEq for CommonMetadata<'_> {
    fn eq(&self, other: &Self) -> bool {
        self.non_empty() == other.non_empty()
    }
}

impl Eq for CommonMetadata<'_> {}

impl Hash for CommonMetadata<'_> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.non_empty().hash(state);
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use std::hash::{BuildHasher, BuildHasherDefault, DefaultHasher};

    use super::*;

    fn hash_of(m: &CommonMetadata<'_>) -> u64 {
        BuildHasherDefault::<DefaultHasher>::default().hash_one(m)
    }

    #[test]
    fn empty_metadata_does_not_allocate() {
        let m = CommonMetadata::new(None, None, None, None, None);
        assert!(m.0.is_none());

        let m = m.with_caption(None, None);
        assert!(m.0.is_none());

        assert_eq!(m.title_source(), None);
        assert!(m.title().is_none());
        assert_eq!(m.caption(), None);
        assert_eq!(m.number(), None);
        assert_eq!(m.anchor(), None);
        assert_eq!(m.anchor_reftext(), None);
        assert!(m.attrlist().is_none());
    }

    #[test]
    fn caption_alone_allocates() {
        let m = CommonMetadata::default().with_caption(Some("Figure 1. ".to_owned()), Some(1));
        assert!(m.0.is_some());
        assert_eq!(m.caption(), Some("Figure 1. "));
        assert_eq!(m.number(), Some(1));
        assert_eq!(m.title_source(), None);
    }

    #[test]
    fn set_caption_replaces_existing_values() {
        let anchor = Span::new("abc");
        let mut m = CommonMetadata::new(None, None, Some(anchor), None, None);
        m.set_caption(Some("Table 2. ".to_owned()), Some(2));
        assert_eq!(m.anchor(), Some(anchor));
        assert_eq!(m.caption(), Some("Table 2. "));
        assert_eq!(m.number(), Some(2));

        m.set_caption(None, None);
        assert_eq!(m.caption(), None);
        assert_eq!(m.number(), None);
    }

    #[test]
    fn an_emptied_allocation_equals_no_allocation() {
        let mut emptied = CommonMetadata::default().with_caption(Some("x".to_owned()), None);
        emptied.set_caption(None, None);
        assert!(emptied.0.is_some());

        let none = CommonMetadata::default();
        assert!(emptied == none);
        assert_eq!(hash_of(&emptied), hash_of(&none));

        let some = CommonMetadata::default().with_caption(Some("x".to_owned()), None);
        assert!(some != none);
        assert!(none != some);
    }
}
