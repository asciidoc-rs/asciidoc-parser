// Adapted from pulldown-cmark, which comes with the following license:
//
// Copyright 2015 Google Inc. All rights reserved.
//
// Permission is hereby granted, free of charge, to any person obtaining a copy
// of this software and associated documentation files (the "Software"), to deal
// in the Software without restriction, including without limitation the rights
// to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
// copies of the Software, and to permit persons to whom the Software is
// furnished to do so, subject to the following conditions:
//
// The above copyright notice and this permission notice shall be included in
// all copies or substantial portions of the Software.
//
// THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
// IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
// FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
// AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
// LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
// OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN
// THE SOFTWARE.

//! String types that facilitate parsing.

use std::{
    borrow::{Borrow, Cow},
    fmt,
    hash::{Hash, Hasher},
    ops::Deref,
    str::from_utf8,
};

use thiserror::Error;

pub(crate) const MAX_INLINE_STR_LEN: usize = 3 * std::mem::size_of::<isize>() - 2;

/// Returned when trying to convert a `&str` into an [`InlineStr`] but it fails
/// because it doesn't fit.
#[derive(Clone, Copy, Debug, Eq, Error, Hash, PartialEq)]
#[error("string is too long to be stored inline")]
pub(crate) struct StringTooLongError;

/// An inline string that can contain almost three words
/// of UTF-8 text.
#[derive(Debug, Clone, Copy, Eq)]
pub(crate) struct InlineStr {
    inner: [u8; MAX_INLINE_STR_LEN],
    len: u8,
}

impl AsRef<str> for InlineStr {
    fn as_ref(&self) -> &str {
        self.deref()
    }
}

impl Hash for InlineStr {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.deref().hash(state);
    }
}

impl From<char> for InlineStr {
    fn from(c: char) -> Self {
        let mut inner = [0u8; MAX_INLINE_STR_LEN];
        c.encode_utf8(&mut inner);
        let len = c.len_utf8() as u8;
        Self { inner, len }
    }
}

impl std::cmp::PartialEq<InlineStr> for InlineStr {
    fn eq(&self, other: &InlineStr) -> bool {
        self.deref() == other.deref()
    }
}

impl TryFrom<&str> for InlineStr {
    type Error = StringTooLongError;

    fn try_from(s: &str) -> Result<InlineStr, StringTooLongError> {
        let len = s.len();
        if len <= MAX_INLINE_STR_LEN {
            let mut inner = [0u8; MAX_INLINE_STR_LEN];

            debug_assert!(
                len <= MAX_INLINE_STR_LEN,
                "InlineStr: len {} exceeds MAX_INLINE_STR_LEN {}",
                len,
                MAX_INLINE_STR_LEN
            );

            if let Some(dest) = inner.get_mut(..len) {
                dest.copy_from_slice(s.as_bytes());
            }

            let len = len as u8;
            Ok(Self { inner, len })
        } else {
            Err(StringTooLongError)
        }
    }
}

impl Deref for InlineStr {
    type Target = str;

    fn deref(&self) -> &str {
        let len = self.len as usize;
        self.inner
            .get(..len)
            .and_then(|bytes| from_utf8(bytes).ok())
            .unwrap_or_default()
    }
}

impl fmt::Display for InlineStr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.as_ref())
    }
}

/// A copy-on-write string that either borrows its text from the parsed
/// source or owns it.
///
/// `CowStr` derefs to [`str`], so most code reads it as a `&str` (through
/// [`as_str`](Self::as_str), [`Deref`], [`AsRef<str>`], or [`Display`]). Two
/// values compare and hash by their text alone.
///
/// How a value stores its text is an implementation detail and may change in
/// any release. The parser borrows from the source where it can and owns the
/// text where it has to (for example, after a substitution changed it), but
/// which choice it makes for any particular value is not part of its API
/// contract. [`as_borrowed`](Self::as_borrowed) reports whether a value happens
/// to borrow; it does not promise that it will.
///
/// [`Display`]: fmt::Display
pub struct CowStr<'a>(Repr<'a>);

/// The storage behind a [`CowStr`].
enum Repr<'a> {
    /// An owned, immutable string.
    Boxed(Box<str>),

    /// A borrowed string.
    Borrowed(&'a str),

    /// A short inline string.
    Inlined(InlineStr),
}

impl AsRef<str> for CowStr<'_> {
    fn as_ref(&self) -> &str {
        self.deref()
    }
}

impl Hash for CowStr<'_> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.deref().hash(state);
    }
}

impl std::clone::Clone for CowStr<'_> {
    fn clone(&self) -> Self {
        Self(match &self.0 {
            Repr::Boxed(s) => match InlineStr::try_from(&**s) {
                Ok(inline) => Repr::Inlined(inline),
                Err(..) => Repr::Boxed(s.clone()),
            },
            Repr::Borrowed(s) => Repr::Borrowed(s),
            Repr::Inlined(s) => Repr::Inlined(*s),
        })
    }
}

impl<'a> std::cmp::PartialEq<CowStr<'a>> for CowStr<'a> {
    fn eq(&self, other: &CowStr<'_>) -> bool {
        self.deref() == other.deref()
    }
}

impl Eq for CowStr<'_> {}

impl<'a> From<&'a str> for CowStr<'a> {
    fn from(s: &'a str) -> Self {
        Self(Repr::Borrowed(s))
    }
}

impl From<String> for CowStr<'_> {
    fn from(s: String) -> Self {
        Self(Repr::Boxed(s.into_boxed_str()))
    }
}

impl From<char> for CowStr<'_> {
    fn from(c: char) -> Self {
        Self(Repr::Inlined(c.into()))
    }
}

impl<'a> From<Cow<'a, str>> for CowStr<'a> {
    fn from(s: Cow<'a, str>) -> Self {
        match s {
            Cow::Borrowed(s) => s.into(),
            Cow::Owned(s) => s.into(),
        }
    }
}

impl<'a> From<CowStr<'a>> for Cow<'a, str> {
    fn from(s: CowStr<'a>) -> Self {
        match s.0 {
            Repr::Boxed(s) => Cow::Owned(s.into()),
            Repr::Inlined(s) => Cow::Owned(s.to_string()),
            Repr::Borrowed(s) => Cow::Borrowed(s),
        }
    }
}

impl<'a> From<Cow<'a, char>> for CowStr<'a> {
    fn from(s: Cow<'a, char>) -> Self {
        (*s).into()
    }
}

impl Deref for CowStr<'_> {
    type Target = str;

    fn deref(&self) -> &str {
        self.0.as_str()
    }
}

impl Borrow<str> for CowStr<'_> {
    fn borrow(&self) -> &str {
        self.deref()
    }
}

impl Repr<'_> {
    fn as_str(&self) -> &str {
        match self {
            Repr::Boxed(b) => b,
            Repr::Borrowed(b) => b,
            Repr::Inlined(s) => s.deref(),
        }
    }
}

impl<'a> CowStr<'a> {
    /// Returns the text as a `&str`.
    pub fn as_str(&self) -> &str {
        self.deref()
    }

    /// Returns the text as a slice of the source it was read from, if this
    /// value borrows it.
    ///
    /// Unlike [`as_str`](Self::as_str), the slice this returns lives as long as
    /// the source (`'a`), not just as long as this `CowStr`. Returns `None`
    /// when the value owns its text. Whether any particular value borrows is
    /// not guaranteed: treat `None` as "copy the text if you need to keep it".
    pub fn as_borrowed(&self) -> Option<&'a str> {
        match self.0 {
            Repr::Borrowed(s) => Some(s),
            Repr::Boxed(_) | Repr::Inlined(_) => None,
        }
    }

    /// Rebuilds this string with no borrow left, so it can outlive the text it
    /// was read from.
    ///
    /// A value that already owns its bytes is returned as-is (only its
    /// *declared* lifetime changes); a borrowed one is copied, preferring the
    /// inline representation for a short string exactly as
    /// [`Clone`](CowStr::clone) does.
    pub(crate) fn into_owned<'dst>(self) -> CowStr<'dst> {
        CowStr(match self.0 {
            Repr::Boxed(b) => Repr::Boxed(b),
            Repr::Inlined(s) => Repr::Inlined(s),
            Repr::Borrowed(b) => match InlineStr::try_from(b) {
                Ok(inline) => Repr::Inlined(inline),
                Err(..) => Repr::Boxed(b.into()),
            },
        })
    }

    /// Convert the `CowStr` into an owned `String`.
    pub fn into_string(self) -> String {
        match self.0 {
            Repr::Boxed(b) => b.into(),
            Repr::Borrowed(b) => b.to_owned(),
            Repr::Inlined(s) => s.deref().to_owned(),
        }
    }

    /// Whether this value borrows its text (test-only storage probe).
    #[cfg(test)]
    pub(crate) fn is_borrowed(&self) -> bool {
        matches!(self.0, Repr::Borrowed(_))
    }

    /// Whether this value owns its text in a heap allocation (test-only
    /// storage probe).
    #[cfg(test)]
    pub(crate) fn is_boxed(&self) -> bool {
        matches!(self.0, Repr::Boxed(_))
    }

    /// Whether this value owns its text inline (test-only storage probe).
    #[cfg(test)]
    pub(crate) fn is_inlined(&self) -> bool {
        matches!(self.0, Repr::Inlined(_))
    }
}

impl fmt::Display for CowStr<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.as_ref())
    }
}

/// Formats the text as a quoted string, exactly as [`str`]'s own `Debug` does,
/// whatever the storage behind it.
impl fmt::Debug for CowStr<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(self.as_str(), f)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::panic)]
    #![allow(clippy::unwrap_used)]

    mod string_too_long_err {
        use crate::strings::StringTooLongError;

        #[test]
        fn impl_debug() {
            let e = StringTooLongError;
            assert_eq!(format!("{e:#?}"), "StringTooLongError");
        }

        #[test]
        fn impl_display() {
            let e = StringTooLongError;
            assert_eq!(e.to_string(), "string is too long to be stored inline");
        }

        #[test]
        fn impl_error() {
            let e: Box<dyn std::error::Error> = Box::new(StringTooLongError);
            assert_eq!(e.to_string(), "string is too long to be stored inline");
            assert!(e.source().is_none());
        }

        #[test]
        fn impl_clone_copy_eq() {
            let e = StringTooLongError;
            let e2 = e;
            #[allow(clippy::clone_on_copy)]
            let e3 = e.clone();
            assert_eq!(e, e2);
            assert_eq!(e2, e3);
        }

        #[test]
        fn impl_hash() {
            use std::collections::HashSet;

            let mut set = HashSet::new();
            set.insert(StringTooLongError);
            assert!(set.contains(&StringTooLongError));
        }

        #[test]
        fn question_mark_into_box_dyn_error() {
            use crate::strings::InlineStr;

            fn convert(s: &str) -> Result<InlineStr, Box<dyn std::error::Error>> {
                Ok(InlineStr::try_from(s)?)
            }

            let err = convert("this string is far too long to be stored inline").unwrap_err();
            assert!(err.downcast_ref::<StringTooLongError>().is_some());
        }
    }

    mod inline_str {
        use std::ops::Deref;

        use crate::strings::*;

        #[test]
        fn from_ascii() {
            let s: InlineStr = 'a'.into();
            assert_eq!("a", s.deref());
        }

        #[test]
        fn from_unicode() {
            let s: InlineStr = '🍔'.into();
            assert_eq!("🍔", s.deref());
        }

        #[test]
        fn impl_debug() {
            let s: InlineStr = 'a'.into();
            assert_eq!(
                format!("{s:#?}"),
                r#"InlineStr {
    inner: [
        97,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
    ],
    len: 1,
}"#
            );
        }

        #[test]
        fn impl_hash() {
            use std::{
                collections::hash_map::DefaultHasher,
                hash::{Hash, Hasher},
            };

            let mut hasher = DefaultHasher::new();
            "🍔".hash(&mut hasher);
            let expected = hasher.finish();

            let s: InlineStr = '🍔'.into();
            let mut hasher = DefaultHasher::new();
            s.hash(&mut hasher);
            let actual = hasher.finish();

            let s: InlineStr = 'a'.into();
            let mut hasher = DefaultHasher::new();
            s.hash(&mut hasher);
            let mismatch = hasher.finish();

            assert_eq!(expected, actual);
            assert_ne!(expected, mismatch);
        }

        #[test]
        fn impl_partial_eq() {
            let s1: InlineStr = '🍔'.into();
            let s2: InlineStr = '🍔'.into();
            let s3: InlineStr = 'a'.into();

            assert_eq!(s1, s2);
            assert_ne!(s1, s3);
        }

        #[test]
        #[allow(clippy::assertions_on_constants)]
        fn max_len_atleast_four() {
            // We need 4 bytes to store a char.
            assert!(MAX_INLINE_STR_LEN >= 4);
        }

        #[test]
        #[cfg(target_pointer_width = "64")]
        fn fits_twentytwo() {
            let s = "0123456789abcdefghijkl";
            let stack_str = InlineStr::try_from(s).unwrap();
            assert_eq!(stack_str.deref(), s);
        }

        #[test]
        #[cfg(target_pointer_width = "64")]
        fn doesnt_fit_twentythree() {
            let s = "0123456789abcdefghijklm";
            let _stack_str = InlineStr::try_from(s).unwrap_err();
        }
    }

    mod cow_str {
        use std::{
            borrow::{Borrow, Cow},
            ops::Deref,
        };

        use crate::strings::*;

        #[test]
        fn size() {
            let size = std::mem::size_of::<CowStr>();
            let word_size = std::mem::size_of::<isize>();
            assert_eq!(3 * word_size, size);
        }

        #[test]
        fn into_owned() {
            // A borrowed short string is copied into the inline
            // representation, a borrowed long one into a box, and a value that
            // already owns its bytes is passed straight through — so the
            // result never borrows, whichever variant it started as.
            fn detach<'a>(s: CowStr<'_>) -> CowStr<'a> {
                s.into_owned()
            }

            let short = String::from("0123456789abcde");
            let long = String::from("0123456789abcdefghijklmnopqrstuvwxyz");

            assert!(detach(CowStr::from(short.as_str())).is_inlined());

            assert!(detach(CowStr::from(long.as_str())).is_boxed());

            assert!(detach(CowStr::from(long.clone())).is_boxed());

            assert!(detach(CowStr::from('x')).is_inlined());

            // The bytes survive every route.
            assert_eq!(detach(CowStr::from(short.as_str())).as_ref(), short);
            assert_eq!(detach(CowStr::from(long.as_str())).as_ref(), long);
        }

        #[test]
        fn char_to_string() {
            let c = '藏';
            let smort: CowStr = c.into();
            let owned: String = smort.to_string();
            let expected = "藏".to_owned();
            assert_eq!(expected, owned);
        }

        #[test]
        #[cfg(target_pointer_width = "64")]
        fn small_boxed_str_clones_to_stack() {
            let s = "0123456789abcde".to_owned();
            let smort: CowStr = s.into();
            let smort_clone = smort.clone();

            assert!(smort_clone.is_inlined(), "Expected a Inlined variant!");
        }

        #[test]
        fn cow_to_cow_str() {
            let s = "some text";
            let cow = Cow::Borrowed(s);
            let actual = CowStr::from(cow);
            let expected = CowStr::from(s);
            assert_eq!(actual, expected);
            assert!(variant_eq(&actual.0, &expected.0));

            let s = "some text".to_string();
            let cow: Cow<str> = Cow::Owned(s.clone());
            let actual = CowStr::from(cow);
            let expected = CowStr::from(s);
            assert_eq!(actual, expected);
            assert!(variant_eq(&actual.0, &expected.0));
        }

        #[test]
        fn cow_str_to_cow() {
            let s = "some text";
            let cow_str = CowStr::from(s);
            let actual = Cow::from(cow_str);
            let expected = Cow::Borrowed(s);
            assert_eq!(actual, expected);
            assert!(variant_eq(&actual, &expected));

            let s = "s";
            let inline_str: InlineStr = InlineStr::try_from(s).unwrap();
            let cow_str = CowStr(Repr::Inlined(inline_str));
            let actual = Cow::from(cow_str);
            let expected: Cow<str> = Cow::Owned(s.to_string());
            assert_eq!(actual, expected);
            assert!(variant_eq(&actual, &expected));

            let s = "s";
            let cow_str = CowStr::from(s.to_string());
            let actual = Cow::from(cow_str);
            let expected: Cow<str> = Cow::Owned(s.to_string());
            assert_eq!(actual, expected);
            assert!(variant_eq(&actual, &expected));
        }

        #[test]
        fn cow_char_to_cow_str() {
            let c = 'c';
            let cow: Cow<char> = Cow::Owned(c);
            let actual = CowStr::from(cow);
            let expected = CowStr::from(c);
            assert_eq!(actual, expected);
            assert!(variant_eq(&actual.0, &expected.0));

            let c = 'c';
            let cow: Cow<char> = Cow::Borrowed(&c);
            let actual = CowStr::from(cow);
            let expected = CowStr::from(c);
            assert_eq!(actual, expected);
            assert!(variant_eq(&actual.0, &expected.0));
        }

        fn variant_eq<T>(a: &T, b: &T) -> bool {
            std::mem::discriminant(a) == std::mem::discriminant(b)
        }

        #[test]
        fn impl_debug_pretty_print_for_inline() {
            let c = '藏';
            let s: CowStr = c.into();

            assert_eq!(format!("{s:#?}"), r#""藏""#);
        }

        #[test]
        fn impl_debug_pretty_print_for_boxed() {
            let s = "blah blah blah".to_string();
            let s: CowStr = s.into();

            assert_eq!(format!("{s:#?}"), r#""blah blah blah""#);
        }

        #[test]
        fn impl_debug_pretty_print_for_borrowed() {
            let s: &'static str = "0123456789abcdefghijklm";
            let s: CowStr = s.into();

            assert_eq!(format!("{s:#?}"), r#""0123456789abcdefghijklm""#);
        }

        #[test]
        fn impl_debug_for_inline() {
            let c = '藏';
            let s: CowStr = c.into();

            assert_eq!(format!("{s:?}"), r#""藏""#);
        }

        #[test]
        fn impl_debug_for_boxed() {
            let s = "blah blah blah".to_string();
            let s: CowStr = s.into();

            assert_eq!(format!("{s:?}"), r#""blah blah blah""#);
        }

        #[test]
        fn impl_debug_for_borrowed() {
            let s: &'static str = "0123456789abcdefghijklm";
            let s: CowStr = s.into();

            assert_eq!(format!("{s:?}"), r#""0123456789abcdefghijklm""#);
        }

        #[test]
        fn impl_clone_boxed_long() {
            let s = "this string won't fit in a box".to_owned();
            let s: CowStr = s.into();
            assert!(s.is_boxed(), "Expected Boxed case");

            let s2 = s.clone();
            assert_eq!(s.deref(), s2.deref());

            assert!(s2.is_boxed(), "Expected Boxed clone");
        }

        #[test]
        fn impl_clone_borrowed() {
            let s = "this long string is borrowed";
            let s: CowStr = s.into();
            assert!(s.is_borrowed(), "Expected Borrowed case");

            let s2 = s.clone();
            assert_eq!(s.deref(), s2.deref());

            assert!(s2.is_borrowed(), "Expected Borrowed clone");
        }

        #[test]
        fn impl_clone_inlined() {
            let s: CowStr = 's'.into();
            assert!(s.is_inlined(), "Expected Inlined case");

            let s2 = s.clone();
            assert_eq!(s.deref(), s2.deref());

            assert!(s2.is_inlined(), "Expected Inlined clone");
        }

        #[test]
        fn impl_hash() {
            use std::{
                collections::hash_map::DefaultHasher,
                hash::{Hash, Hasher},
            };

            let mut hasher = DefaultHasher::new();
            "🍔".hash(&mut hasher);
            let expected = hasher.finish();

            let s: CowStr = '🍔'.into();
            assert!(s.is_inlined(), "Expected Inlined case");
            let mut hasher = DefaultHasher::new();
            s.hash(&mut hasher);
            let actual = hasher.finish();
            assert_eq!(expected, actual);

            let s = CowStr::from("🍔");
            let mut hasher = DefaultHasher::new();
            s.hash(&mut hasher);
            let actual = hasher.finish();
            assert_eq!(expected, actual);

            let s = "🍔".to_owned();
            let s: CowStr = s.into();
            assert!(s.is_boxed(), "Expected Boxed case");
            let mut hasher = DefaultHasher::new();
            s.hash(&mut hasher);
            assert_eq!(expected, actual);
        }

        #[test]
        fn impl_from_str() {
            let s = "xyz";
            let s: CowStr = s.into();
            assert_eq!(s.deref(), "xyz");

            assert!(s.is_borrowed(), "Expected Borrowed case");
        }

        #[test]
        fn as_str() {
            assert_eq!(CowStr::from("xyz").as_str(), "xyz");
            assert_eq!(CowStr::from("xyz".to_string()).as_str(), "xyz");
            assert_eq!(CowStr::from('x').as_str(), "x");
        }

        #[test]
        fn as_borrowed() {
            // The returned slice carries the source lifetime, so it outlives
            // the `CowStr` it came from.
            let source = String::from("some source text");
            let borrowed = {
                let s = CowStr::from(source.as_str());
                s.as_borrowed()
            };
            assert_eq!(borrowed, Some("some source text"));

            assert_eq!(CowStr::from("owned".to_string()).as_borrowed(), None);
            assert_eq!(CowStr::from('x').as_borrowed(), None);
        }

        #[test]
        fn impl_borrow() {
            let s: CowStr = "xyz".into();
            let s: &str = s.borrow();
            assert_eq!(s, "xyz");
        }

        #[test]
        fn into_string_boxed() {
            let s = "this string won't fit in a box".to_owned();
            let s: CowStr = s.into();
            assert!(s.is_boxed(), "Expected Boxed case");

            let s2 = s.into_string();
            assert_eq!(&s2, "this string won't fit in a box");
        }

        #[test]
        fn into_string_borrowed() {
            let s = "this long string is borrowed";
            let s: CowStr = s.into();
            assert!(s.is_borrowed(), "Expected Borrowed case");

            let s2 = s.into_string();
            assert_eq!(&s2, "this long string is borrowed");
        }

        #[test]
        fn into_string_inlined() {
            let s: CowStr = 's'.into();
            assert!(s.is_inlined(), "Expected Inlined case");

            let s2 = s.into_string();
            assert_eq!(&s2, "s");
        }
    }
}
