use std::ops::{Range, RangeFrom, RangeTo};

use bytecount::num_chars;
use memchr::Memchr;

use super::Span;

impl<'src> Span<'src> {
    /// Returns the requested subrange of this input span.
    ///
    /// The range is expected to be in bounds; callers pass internally-derived
    /// ranges, so an out-of-bounds range indicates a parser bug. Debug builds
    /// assert loudly to surface such a bug in tests. Release builds fall back
    /// to an empty span (rather than silently returning the whole span, which
    /// would masquerade as valid location data).
    pub(crate) fn slice(&self, range: Range<usize>) -> Self {
        debug_assert!(
            self.data.get(range.clone()).is_some(),
            "slice: range {:?} is out of bounds for data of length {}",
            range,
            self.data.len()
        );

        self.data
            .get(range)
            .map_or_else(|| self.empty(), |s| self.slice_internal(s))
    }

    /// Returns the requested subrange of this input span.
    ///
    /// The range is expected to be in bounds; callers pass internally-derived
    /// ranges, so an out-of-bounds range indicates a parser bug. Debug builds
    /// assert loudly to surface such a bug in tests. Release builds fall back
    /// to an empty span (rather than silently returning the whole span, which
    /// would masquerade as valid location data).
    pub(crate) fn slice_from(&self, range: RangeFrom<usize>) -> Self {
        debug_assert!(
            self.data.get(range.clone()).is_some(),
            "slice_from: range {:?} is out of bounds for data of length {}",
            range,
            self.data.len()
        );

        self.data
            .get(range)
            .map_or_else(|| self.empty(), |s| self.slice_internal(s))
    }

    /// Returns the requested subrange of this input span.
    ///
    /// The range is expected to be in bounds; callers pass internally-derived
    /// ranges, so an out-of-bounds range indicates a parser bug. Debug builds
    /// assert loudly to surface such a bug in tests. Release builds fall back
    /// to an empty span (rather than silently returning the whole span, which
    /// would masquerade as valid location data).
    pub(crate) fn slice_to(&self, range: RangeTo<usize>) -> Self {
        debug_assert!(
            self.data.get(range).is_some(),
            "slice_to: range {:?} is out of bounds for data of length {}",
            range,
            self.data.len()
        );

        self.data
            .get(range)
            .map_or_else(|| self.empty(), |s| self.slice_internal(s))
    }

    /// Returns an empty span anchored at the start of this span.
    ///
    /// Used as a clearly-degenerate fallback when an internal slice request is
    /// out of bounds in a release build; debug builds panic before reaching
    /// here so the underlying parser bug surfaces in tests.
    /// Slices this span at each of `ranges`, returning the spans in the same
    /// order. Each result equals what [`slice`](Self::slice) would give for
    /// its range.
    ///
    /// `slice` finds a slice's line and column by scanning everything before
    /// it, so slicing many places in a large span one at a time costs time in
    /// proportion to their count times the span's length. This visits the
    /// ranges in offset order with a cursor that only ever moves forward, so
    /// the whole batch scans the span once.
    pub(crate) fn slice_many(&self, ranges: &[Range<usize>]) -> Vec<Self> {
        let mut by_start: Vec<(usize, &Range<usize>)> = ranges.iter().enumerate().collect();
        by_start.sort_by_key(|(_, range)| range.start);

        let mut cursor = *self;
        let mut cursor_start = 0;

        let mut spans: Vec<(usize, Self)> = by_start
            .into_iter()
            .map(|(index, range)| {
                cursor = cursor.slice_from(range.start - cursor_start..);
                cursor_start = range.start;
                (index, cursor.slice_to(..range.len()))
            })
            .collect();

        spans.sort_by_key(|(index, _)| *index);
        spans.into_iter().map(|(_, span)| span).collect()
    }

    fn empty(&self) -> Self {
        Self {
            data: "",
            line: self.line,
            col: self.col,
            offset: self.offset,
        }
    }

    /// Returns the first position where `predicate` returns `true`.
    pub(crate) fn position<P>(&self, predicate: P) -> Option<usize>
    where
        P: Fn(char) -> bool,
    {
        for (o, c) in self.data.char_indices() {
            if predicate(c) {
                return Some(o);
            }
        }

        None
    }

    fn slice_internal(&self, slice_data: &'src str) -> Self {
        let offset = offset(self.data, slice_data);

        if offset == 0 {
            return Self {
                data: slice_data,
                line: self.line,
                col: self.col,
                offset: self.offset,
            };
        }

        debug_assert!(
            offset <= self.data.len(),
            "slice_internal: offset {} is out of bounds for data of length {}",
            offset,
            self.data.len()
        );

        let old_data = self.data.get(..offset).unwrap_or(self.data);
        let new_line_iter = Memchr::new(b'\n', old_data.as_bytes());

        let mut lines_to_add = 0;
        let mut last_index = None;
        for i in new_line_iter {
            lines_to_add += 1;
            last_index = Some(i);
        }

        let last_index = last_index.map_or(0, |v| v + 1);
        let col = old_data.as_bytes().get(last_index..).map_or(0, num_chars);

        Self {
            data: slice_data,
            line: self.line + lines_to_add,
            col: if lines_to_add == 0 {
                self.col + col
            } else {
                // When going to a new line, char starts at 1.
                col + 1
            },
            offset: self.offset + offset,
        }
    }
}

/// Slices one span at a sequence of ranges, each answered exactly as
/// [`Span::slice`] would answer it, in time proportional to the span's length
/// overall rather than per slice — provided the ranges mostly arrive in
/// ascending start order.
///
/// [`Span::slice`] finds a slice's line and column by scanning everything
/// before it, so a rebuild slicing one long span at each of many ascending
/// offsets pays for the whole prefix every time. This keeps the last slice's
/// start as a position that only moves forward, and scans from there. A range
/// starting before that position (or one `slice` itself would reject) falls
/// back to slicing the whole span — correct, merely not faster. This is the
/// incremental form of [`Span::slice_many`], for callers that discover their
/// ranges one at a time.
#[derive(Clone, Copy, Debug)]
pub(crate) struct SpanCursor<'src> {
    base: Span<'src>,
    at: Span<'src>,
    at_offset: usize,
}

impl<'src> SpanCursor<'src> {
    /// A cursor over `base`, positioned at its start.
    pub(crate) fn new(base: Span<'src>) -> Self {
        Self {
            base,
            at: base,
            at_offset: 0,
        }
    }

    /// A cursor over `base`, positioned at the start of `start`, a slice of
    /// `base` whose line and column are therefore already known. The first
    /// range is then scanned for from there, not from the start of `base`.
    ///
    /// A `start` that is not a slice of `base` is ignored, which leaves the
    /// cursor at the start of `base`.
    pub(crate) fn starting_at(base: Span<'src>, start: Span<'src>) -> Self {
        let at_offset = start.offset.wrapping_sub(base.offset);

        // Compared by address, as in `is_over`: `start` may come from another
        // text whose offsets happen to fall inside `base`.
        match base.data.get(at_offset..) {
            Some(data) if std::ptr::eq(data.as_ptr(), start.data.as_ptr()) => Self {
                base,
                at: Span { data, ..start },
                at_offset,
            },

            _ => Self::new(base),
        }
    }

    /// The span this cursor slices.
    pub(crate) fn base(&self) -> Span<'src> {
        self.base
    }

    /// Reports whether this cursor slices exactly `span`: the same bytes at
    /// the same position (compared by address, not content, so the check is
    /// constant-time), with the same line, column, and offset — so that
    /// [`slice`](Self::slice) answers what `span.slice` itself would.
    pub(crate) fn is_over(&self, span: Span<'src>) -> bool {
        std::ptr::eq(self.base.data, span.data)
            && self.base.line == span.line
            && self.base.col == span.col
            && self.base.offset == span.offset
    }

    /// Returns what `self.base().slice(range)` returns.
    pub(crate) fn slice(&mut self, range: Range<usize>) -> Span<'src> {
        if range.start < self.at_offset || self.base.data.get(range.clone()).is_none() {
            return self.base.slice(range);
        }

        self.at = self.at.slice_from(range.start - self.at_offset..);
        self.at_offset = range.start;
        self.at.slice_to(..range.len())
    }
}

fn offset(first: &str, second: &str) -> usize {
    let p1 = first.as_ptr();
    let p2 = second.as_ptr();
    p2 as usize - p1 as usize
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    mod slice {
        use crate::tests::prelude::*;

        #[test]
        fn base_case() {
            let s = crate::Span::new("abcdef");

            assert_eq!(
                s.slice(1..4),
                Span {
                    data: "bcd",
                    line: 1,
                    col: 2,
                    offset: 1,
                }
            );
        }

        // Out-of-bounds only panics in debug builds, where the `debug_assert!`
        // fires; release builds fall back to an empty span instead.
        #[test]
        #[cfg(debug_assertions)]
        #[should_panic(expected = "slice: range 4..8 is out of bounds for data of length 6")]
        fn out_of_bounds_panics() {
            let s = crate::Span::new("abcdef");
            let _ = s.slice(4..8);
        }
    }

    mod slice_many {
        /// Each span matches slicing its range on its own, whatever order
        /// the ranges come in, including repeated, overlapping, and empty
        /// ranges and multi-byte characters (issue #1442).
        #[test]
        fn matches_slicing_each_range_issue_1442() {
            let s = crate::Span::new("ab\ncdé\n\nfgh\nij");

            let ranges = [
                9..12,
                0..2,
                4..7,
                4..7,
                3..5,
                0..0,
                8..8,
                14..15,
                12..14,
                0..15,
            ];

            let expected: Vec<_> = ranges.iter().map(|r| s.slice(r.clone())).collect();
            assert_eq!(s.slice_many(&ranges), expected);
        }

        /// Slicing starts from the span's own position, not from the start of
        /// its source (issue #1442).
        #[test]
        fn starts_from_the_span_position_issue_1442() {
            let root = crate::Span::new("one\ntwo three\nfour");
            let s = root.slice_from(8..);

            let ranges = [6..10, 0..5, 2..3];
            let expected: Vec<_> = ranges.iter().map(|r| s.slice(r.clone())).collect();
            assert_eq!(s.slice_many(&ranges), expected);
        }

        #[test]
        fn empty() {
            let s = crate::Span::new("abc");
            assert!(s.slice_many(&[]).is_empty());
        }
    }

    mod span_cursor {
        use crate::span::SpanCursor;

        /// Every slice equals slicing the base directly, whether the ranges
        /// ascend (the cursor moves forward), go back (the fallback), repeat,
        /// or are empty, across lines and multi-byte characters (issue #1462).
        #[test]
        fn matches_slicing_the_base_issue_1462() {
            let root = crate::Span::new("zz\nab\ncdé\n\nfgh\nij");
            let base = root.slice_from(3..);

            let ranges = [
                0..2,
                3..5,
                4..7,
                4..7,
                8..8,
                9..12,
                1..4,
                12..14,
                14..15,
                0..15,
                15..15,
            ];

            let mut cursor = SpanCursor::new(base);
            assert_eq!(cursor.base(), base);

            for range in ranges {
                assert_eq!(
                    cursor.slice(range.clone()),
                    base.slice(range.clone()),
                    "range {range:?}"
                );
            }
        }

        /// Wherever a cursor starts, it slices as the base does, before that
        /// place too.
        #[test]
        fn starting_at_matches_slicing_the_base() {
            let root = crate::Span::new("zz\nab\ncdé\n\nfgh\nij");
            let base = root.slice_from(3..);
            let len = base.data().len();

            for at in (0..=len).filter(|at| base.data().is_char_boundary(*at)) {
                let start = base.slice(at..len);

                for range in [at..len, at..at, 0..at, 0..2, 3..7, 9..12, 15..15] {
                    let mut cursor = SpanCursor::starting_at(base, start);
                    assert_eq!(cursor.base(), base);

                    assert_eq!(
                        cursor.slice(range.clone()),
                        base.slice(range.clone()),
                        "range {range:?} from {at}"
                    );
                }
            }
        }

        /// A start that is not a slice of the base is not trusted, whether its
        /// offset lies outside the base or happens to fall inside it.
        #[test]
        fn starting_at_ignores_a_span_of_another_text() {
            let root = crate::Span::new("zz\nab\ncd");
            let base = root.slice_from(3..);
            let other = crate::Span::new("a longer text on one line");

            for start in [root, other.slice(5..7), other.slice(20..22)] {
                let mut cursor = SpanCursor::starting_at(base, start);
                assert_eq!(cursor.slice(3..5), base.slice(3..5));
            }
        }

        /// A range [`Span::slice`] itself rejects is handed to it unchanged,
        /// so it fails the same way.
        #[test]
        #[cfg(debug_assertions)]
        #[should_panic(expected = "slice: range 4..8 is out of bounds for data of length 6")]
        fn out_of_bounds_panics() {
            let mut cursor = SpanCursor::new(crate::Span::new("abcdef"));
            let _ = cursor.slice(4..8);
        }
    }

    mod slice_from {
        use crate::tests::prelude::*;

        #[test]
        fn base_case() {
            let s = crate::Span::new("abcdef");

            assert_eq!(
                s.slice_from(2..),
                Span {
                    data: "cdef",
                    line: 1,
                    col: 3,
                    offset: 2,
                }
            );
        }

        // Out-of-bounds only panics in debug builds, where the `debug_assert!`
        // fires; release builds fall back to an empty span instead.
        #[test]
        #[cfg(debug_assertions)]
        #[should_panic(expected = "slice_from: range 7.. is out of bounds for data of length 6")]
        fn out_of_bounds_panics() {
            let s = crate::Span::new("abcdef");
            let _ = s.slice_from(7..);
        }
    }

    mod slice_to {
        use crate::tests::prelude::*;

        #[test]
        fn base_case() {
            let s = crate::Span::new("abcdef");

            assert_eq!(
                s.slice_to(..3),
                Span {
                    data: "abc",
                    line: 1,
                    col: 1,
                    offset: 0,
                }
            );
        }

        // Out-of-bounds only panics in debug builds, where the `debug_assert!`
        // fires; release builds fall back to an empty span instead.
        #[test]
        #[cfg(debug_assertions)]
        #[should_panic(expected = "slice_to: range ..9 is out of bounds for data of length 6")]
        fn out_of_bounds_panics() {
            let s = crate::Span::new("abcdef");
            let _ = s.slice_to(..9);
        }
    }

    mod empty {
        use crate::tests::prelude::*;

        // `empty()` is the release-build fallback that the slice functions
        // reach for an out-of-bounds range (debug builds panic before
        // reaching it). It returns a zero-length span anchored at the
        // start of `self`.
        #[test]
        fn anchors_at_start_of_span() {
            let s = crate::Span::new("abcdef").slice_from(2..);

            assert_eq!(
                s.empty(),
                Span {
                    data: "",
                    line: 1,
                    col: 3,
                    offset: 2,
                }
            );
        }
    }
}
