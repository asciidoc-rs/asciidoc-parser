use crate::{
    Parser, Span,
    blocks::{Block, block::BlockParseOutcome},
    span::MatchedItem,
    warnings::{MatchAndWarnings, Warning},
};

/// Parse blocks until end of input or a pre-determined stop condition is
/// reached.
pub(crate) fn parse_blocks_until<'src, F>(
    mut source: Span<'src>,
    mut f: F,
    parser: &mut Parser,
) -> MatchAndWarnings<'src, MatchedItem<'src, Vec<Block<'src>>>>
where
    F: FnMut(&Span<'src>, &Parser) -> bool,
{
    let mut blocks: Vec<Block<'src>> = vec![];
    let mut warnings: Vec<Warning<'src>> = vec![];

    source = source.discard_empty_lines();

    // Bound native recursion (issue #885). This scope is one level of block
    // nesting; if the running depth already exceeds `max-block-nesting`, refuse
    // to descend — parse no blocks and leave `source` unconsumed — so a crafted
    // document (strictly-increasing delimiters, deeply-nested sections, …)
    // cannot overflow the stack and abort the host. Non-empty over-nested
    // content is truncated with a warning; genuinely empty content is dropped
    // silently (nothing is lost).
    if parser.block_nesting_limit_reached() {
        if !source.data().is_empty() {
            parser.warn_block_nesting_exceeded(source.take_normalized_line().item, &mut warnings);
        }

        return MatchAndWarnings {
            item: MatchedItem {
                item: blocks,
                after: source,
            },
            warnings,
        };
    }

    parser.block_nesting_depth += 1;

    while !source.data().is_empty() {
        // The predicate is given the parser (as a shared borrow) so a stop
        // condition can consult the running document-attribute state — notably
        // `leveloffset`, which shifts the effective level a section boundary is
        // compared against. Every block preceding `source` (including any
        // `:leveloffset:` attribute entry) has already been applied to the
        // parser at this point, so the offset it reads is current.
        if f(&source, parser) {
            break;
        }

        let mut maw = Block::parse_with_outcome(source, parser);

        if !maw.warnings.is_empty() {
            warnings.append(&mut maw.warnings);
        }

        // Attribute entries that sat between a block's metadata and the block
        // itself come first in document order.
        let (attribute_entries, outcome) = maw.item.split_attribute_entries();
        blocks.extend(attribute_entries.into_iter().map(Block::DocumentAttribute));

        // Where the outcome says parsing should resume. `NoMatch` consumed
        // nothing, so it resumes where this iteration began — which the
        // progress rule below turns into an advance.
        let after = match outcome {
            BlockParseOutcome::Parsed(mi) => {
                let after = mi.after;
                if !is_standalone_comment(&mi.item) {
                    blocks.push(mi.item);
                }
                after
            }

            // A dropped block (`attribute-missing=drop-line`) contributes no
            // block, but parsing must still advance past its source.
            BlockParseOutcome::Dropped(after) => after,

            BlockParseOutcome::NoMatch | BlockParseOutcome::AfterAttributeEntries { .. } => source,
        };

        // Progress guarantee. This loop is bounded on `source` being non-empty,
        // not on it having moved, so an outcome that consumed nothing would
        // spin here forever. Consume a line ourselves instead: whatever the
        // block parsers could not make a block of is dropped exactly as a blank
        // line would be, and the loop is guaranteed to advance because
        // `take_normalized_line` consumes at least one byte of a non-empty
        // source.
        //
        // `NoMatch` on a non-blank source is the case that actually arrives
        // here (issue #1234). `source` is non-blank by the loop guard and the
        // `discard_empty_lines` calls, yet no block could be made of it — which
        // happens for a line that is not blank by `Span::take_empty_line`'s
        // reckoning (space and tab only) but holds nothing a block can be built
        // from: a lone vertical tab (U+000B), form feed (U+000C), or carriage
        // return, each of which the block parsers discard as trailing
        // whitespace. Dropping just that line, rather than ending the loop,
        // keeps whatever follows it parsing. A `Parsed` or `Dropped` outcome
        // that reports no progress is not expected to occur, and takes the same
        // recovery.
        let after = if after.byte_offset() > source.byte_offset() {
            after
        } else {
            source.take_normalized_line().after
        };

        source = after.discard_empty_lines();
    }

    parser.block_nesting_depth -= 1;

    // The blocks were pushed one at a time, so the vector can hold up to
    // twice as many as it does (and a single block sits in room for four);
    // give the slack back now that it is final.
    blocks.shrink_to_fit();

    MatchAndWarnings {
        item: MatchedItem {
            item: blocks,
            after: source,
        },
        warnings,
    }
}

/// Splits `text` into lines and joins them with LF, removing each line's line
/// ending as Asciidoctor's reader does (`String#chomp` on each line).
///
/// Each line loses one trailing `\n`, `\r\n`, or (on a last line with no
/// `\n`) `\r`, and nothing else: a carriage return before that line ending,
/// or elsewhere in a line, is content and is kept. The result therefore has no
/// line ending after its last line. When `text` has no carriage return, the
/// result is borrowed from it.
pub(crate) fn normalize_line_endings(text: &str) -> std::borrow::Cow<'_, str> {
    if !text.contains('\r') {
        return std::borrow::Cow::Borrowed(text.strip_suffix('\n').unwrap_or(text));
    }

    std::borrow::Cow::Owned(
        text.split_inclusive('\n')
            .map(|line| {
                let line = line.strip_suffix('\n').unwrap_or(line);
                line.strip_suffix('\r').unwrap_or(line)
            })
            .collect::<Vec<_>>()
            .join("\n"),
    )
}

/// Reports whether `block` is a standalone line comment: a paragraph made of
/// nothing but comment lines, with no metadata (title, anchor, or attribute
/// list) of its own.
///
/// Asciidoctor drops such a comment while it reads lines, so it contributes no
/// block to the document; [`parse_blocks_until`] skips it the same way (issue
/// #1580). It has still served its purpose as a block boundary by then. A
/// comment that carries metadata is kept, since that metadata would otherwise
/// be lost.
fn is_standalone_comment(block: &Block<'_>) -> bool {
    use crate::blocks::IsBlock;

    matches!(
        block,
        Block::Simple(simple)
            if simple.is_comment_only()
                && simple.title_source().is_none()
                && simple.anchor().is_none()
                && simple.attrlist().is_none()
    )
}
