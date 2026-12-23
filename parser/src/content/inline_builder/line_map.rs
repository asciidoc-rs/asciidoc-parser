//! Lines up a [`Text`](crate::inlines::InlineNode::Text) run with its source,
//! line by line.
//!
//! A content read from several lines is seeded with those lines joined by a
//! line feed, and the result is not always a slice of the source: a CRLF source
//! keeps a carriage return ahead of each line feed, a line comment between two
//! lines is dropped (as is a block title below a description-list item's
//! text), and the lines below a list item's first lose the indent they share.
//! A content of one line is not always its source's slice either: it can lose
//! its indent (a `[normal]` paragraph that would otherwise be literal), and its
//! source can run on past it over a comment line below it. Each line of such a
//! run is still a slice of its own source line, though, so the run maps onto
//! its source exactly, line by line, with each line feed standing for the
//! bytes between two lines. [`line_up`] finds that mapping.
//!
//! It is what lets
//! [`build_match_string`](super::quotes::build_match_string) lay such a run
//! down as one exact piece per line, so that every node built from the run has
//! an honest `location` of its own, rather than the run's whole span.

use std::ops::Range;

/// One line of a run's text, and where that line lies in the run's source.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct Line {
    /// Byte offset of the line in the run's text.
    pub(super) text: usize,

    /// Byte offset of the line in the run's source.
    pub(super) src: usize,

    /// Byte length of the line, the same in both.
    pub(super) len: usize,
}

/// Lines up `text`, a run's value, with `source`, the source its location
/// covers, or returns `None` if `text` is empty or the two do not line up.
///
/// They line up when the text's lines are the source's lines, in order, except
/// that:
///
/// - a source line may end with the carriage return of a CRLF line ending;
/// - a source line may start with indent that the text's line lacks;
/// - a source line between two of the text's lines may be missing from the text
///   altogether, if it could be one a content drops (a line comment or a block
///   title: one that starts with `//` or `.`).
///
/// - the source may go on past the text's last line with lines that could be
///   ones a content drops, as a content's source runs on over a comment below
///   its last line.
///
/// The first line of each starts at the run's start, so it is never dropped.
/// The text's line feeds are then exactly the bytes between two of its lines in
/// the source.
///
/// So a text of a single line lines up too, when its source is that line behind
/// indent, or runs on past it over lines that could be dropped.
///
/// A run whose text is not its source for any other reason does not line up,
/// so it keeps the coarse location it has always had. A value an attribute
/// reference expanded to is located at the reference, which is not the value
/// behind indent (`{name}`, `\{name}`, `{counter:name}` all start with a
/// character no indent holds), unless the value is the reference's own text,
/// which then maps onto it byte for byte.
///
/// An empty text does not line up either, so that
/// [`build_match_string`](super::quotes::build_match_string) still lays its run
/// down as a piece: a run whose only line is empty would have none, since an
/// empty line has no piece of its own.
pub(super) fn line_up(text: &str, source: &str) -> Option<Vec<Line>> {
    if text.is_empty() || !may_start_with_first_line(text, source) {
        return None;
    }

    let mut source_lines = split_lines(source).peekable();
    let mut lines = vec![];

    for (index, (text_offset, text_line)) in split_lines(text).enumerate() {
        let is_last = text_offset + text_line.len() == text.len();

        loop {
            let (source_offset, source_line) = source_lines.next()?;
            let is_last_source = source_lines.peek().is_none();

            // Every source line but the last ends with the line ending the
            // text replaced with a line feed.
            let source_line = if is_last_source {
                source_line
            } else {
                source_line.strip_suffix('\r').unwrap_or(source_line)
            };

            // Only the text's last line can be the source's last.
            if (is_last || !is_last_source)
                && let Some(indent) = indent_before(source_line, text_line)
            {
                lines.push(Line {
                    text: text_offset,
                    src: source_offset + indent,
                    len: text_line.len(),
                });

                break;
            }

            if index == 0 || !could_be_dropped(source_line) {
                return None;
            }
        }
    }

    // Past the text's last line, only lines that a content drops.
    source_lines
        .all(|(_, source_line)| could_be_dropped(source_line))
        .then_some(lines)
}

/// The source offset, relative to the run's source, that the text offset
/// `offset` maps to, given the run's [`line_up`] lines.
///
/// A text offset that falls within a line, or at either of its ends, maps to
/// the same place in that line's source, so the offset of a line feed maps to
/// the end of the line before it and the offset just past one to the start of
/// the line after it. The source that lies between two lines is therefore
/// part of a range that covers the line feed, and of no range that does not.
fn source_offset(lines: &[Line], offset: usize) -> usize {
    let index = lines.partition_point(|line| line.text + line.len < offset);

    lines.get(index).or(lines.last()).map_or(0, |line| {
        line.src + offset.saturating_sub(line.text).min(line.len)
    })
}

/// The range of a run's source, relative to its start, that the text range
/// `range` of the run covers, given the run's [`line_up`] lines.
pub(super) fn source_range(lines: &[Line], range: Range<usize>) -> Range<usize> {
    source_offset(lines, range.start)..source_offset(lines, range.end)
}

/// The lines of `text` (split at each line feed, which is not part of either
/// line), each with its byte offset.
fn split_lines(text: &str) -> impl Iterator<Item = (usize, &str)> {
    text.split('\n').scan(0, |offset, line| {
        let start = *offset;
        *offset += line.len() + 1;
        Some((start, line))
    })
}

/// How much indent `source_line` has ahead of `text_line`, if `source_line`
/// is `text_line` with only spaces and tabs ahead of it.
fn indent_before(source_line: &str, text_line: &str) -> Option<usize> {
    let indent = source_line.strip_suffix(text_line)?;

    indent
        .bytes()
        .all(|byte| byte == b' ' || byte == b'\t')
        .then_some(indent.len())
}

/// Whether the first line of `source` could be the first line of `text` behind
/// indent: `false` only where [`line_up`] would find that it is not.
///
/// This reads no more of `source` than its indent and the length of that line
/// of `text`, where finding the end of the first line of `source` can take a
/// scan of all of it. Every node of a value that an attribute reference
/// expanded can have the source of that whole value as its location, and a scan
/// of it for each of them is quadratic.
fn may_start_with_first_line(text: &str, source: &str) -> bool {
    let blanks = [' ', '\t'];
    let line = text.split('\n').next().unwrap_or_default();

    source
        .trim_start_matches(blanks)
        .strip_prefix(line.trim_start_matches(blanks))
        .is_some_and(|rest| rest.is_empty() || rest.starts_with(['\n', '\r']))
}

/// Whether `source_line` could be a line that a content reads past without
/// keeping: a line comment (`// …`), or a block title (`.Title`) below a
/// description-list item's text.
fn could_be_dropped(source_line: &str) -> bool {
    source_line.starts_with("//") || source_line.starts_with('.')
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::{Line, line_up, source_offset, source_range};

    fn line(text: usize, src: usize, len: usize) -> Line {
        Line { text, src, len }
    }

    #[test]
    fn a_crlf_source_lines_up() {
        assert_eq!(
            line_up("ab\ncd\ne", "ab\r\ncd\r\ne").unwrap(),
            [line(0, 0, 2), line(3, 4, 2), line(6, 8, 1)]
        );
    }

    #[test]
    fn a_dropped_comment_or_title_line_lines_up() {
        assert_eq!(
            line_up("a\nb", "a\n// c\r\n.T\nb").unwrap(),
            [line(0, 0, 1), line(2, 11, 1)]
        );
    }

    #[test]
    fn dropped_lines_past_the_last_line_line_up() {
        // A content's source runs on over the comment lines below its last.
        assert_eq!(
            line_up("a\nb", "a\r\nb\r\n// c\r\n.T").unwrap(),
            [line(0, 0, 1), line(2, 3, 1)]
        );
    }

    #[test]
    fn a_line_that_lost_its_indent_lines_up() {
        assert_eq!(
            line_up("a\n b\nc", "a\r\n \t b\n  c").unwrap(),
            [line(0, 0, 1), line(2, 5, 2), line(5, 10, 1)]
        );
    }

    #[test]
    fn an_empty_first_or_last_line_lines_up() {
        // What a run that starts or ends with a line feed holds: the source
        // starts at the end of one line, or ends at the start of another.
        assert_eq!(
            line_up("\nb\n", "\r\nb\r\n  ").unwrap(),
            [line(0, 0, 0), line(1, 2, 1), line(3, 7, 0)]
        );
    }

    #[test]
    fn a_single_line_lines_up() {
        // One that lost its indent.
        assert_eq!(line_up("b c", " \tb c").unwrap(), [line(0, 2, 3)]);

        // One whose source runs on over a comment line below it, past a CRLF
        // line ending.
        assert_eq!(line_up("b c", "b c\r\n// d").unwrap(), [line(0, 0, 3)]);
    }

    #[test]
    fn an_empty_text_is_not_lined_up() {
        // Not even with a source it would line up with: an empty line has no
        // piece of its own to be laid down as.
        assert_eq!(line_up("", "  "), None);
    }

    #[test]
    fn text_that_is_not_its_sources_lines_does_not_line_up() {
        // An attribute's value, in place of the reference to it, even where the
        // value is the reference's own last characters.
        assert_eq!(line_up("a\nb", "{x}"), None);
        assert_eq!(line_up("v", "{x}"), None);
        assert_eq!(line_up("x}", "{x}"), None);

        // An escaped reference, in place of the escape.
        assert_eq!(line_up("{x}", "\\{x}"), None);

        // A counter's value, in place of the directive.
        assert_eq!(line_up("1", "{counter:n}"), None);

        // A first line that is not the source's first.
        assert_eq!(line_up("a\nb", "x\na\nb"), None);
        assert_eq!(line_up("a\nb", "// x\na\nb"), None);

        // A line the source holds but a content never drops.
        assert_eq!(line_up("a\nb", "a\nx\nb"), None);

        // Text ahead of the line other than indent.
        assert_eq!(line_up("a\nb", "a\nxb"), None);

        // A last line that is not the source's last.
        assert_eq!(line_up("a\nb", "a\nb\nc"), None);
        assert_eq!(line_up("a", "a\nb"), None);

        // Fewer lines in the source than in the text.
        assert_eq!(line_up("a\nb\nc", "a\r\nb"), None);

        // A source whose lines run out while one that could be dropped is read
        // past.
        assert_eq!(line_up("a\nb", "a\n// c"), None);
    }

    #[test]
    fn offsets_map_line_by_line() {
        let lines = line_up("ab\ncd", "ab\r\n// x\n  cd").unwrap();

        // Within the first line, and at its end, where its line feed is.
        assert_eq!(source_offset(&lines, 0), 0);
        assert_eq!(source_offset(&lines, 2), 2);

        // Just past that line feed: the start of the next line's text.
        assert_eq!(source_offset(&lines, 3), 11);
        assert_eq!(source_offset(&lines, 5), 13);

        // Past the end, the end of the last line.
        assert_eq!(source_offset(&lines, 9), 13);

        let source = "ab\r\n// x\n  cd";
        assert_eq!(&source[source_range(&lines, 1..4)], "b\r\n// x\n  c");
        assert_eq!(&source[source_range(&lines, 3..5)], "cd");
    }

    #[test]
    fn no_lines_map_every_offset_to_the_start() {
        assert_eq!(source_offset(&[], 3), 0);
    }
}
