//! Parses arbitrary UTF-8 input, then walks every block (including the nested
//! documents of AsciiDoc table cells) and forces every piece of inline content
//! through both the memoized HTML rendering and a fresh `render_with` fold.

#![no_main]

use asciidoc_parser::{
    Document, Parser,
    blocks::{Block, BlockSelector, FindBlocks, IsBlock, TableCellContent},
    content::Content,
    parser::HtmlInlineRenderer,
};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Ok(source) = std::str::from_utf8(data) else {
        return;
    };

    let parser = Parser::default();
    let doc = parser.clone().parse(source);
    exercise_document(&doc, &parser);
});

fn exercise_document(doc: &Document, parser: &Parser) {
    let _ = doc.doctitle();
    let _ = doc.doctitle_sanitized();
    let _ = doc.subtitle();
    let _ = doc.header().title();

    for warning in doc.warnings() {
        let _ = format!("{warning:?}");
    }

    // The `Debug` rendering touches every field of every node in the tree.
    let _ = format!("{doc:?}");

    let selector = BlockSelector::new().traverse_documents(true);
    for block in doc.find_blocks(&selector) {
        exercise_block(block, parser);
    }
}

fn exercise_block(block: &Block<'_>, parser: &Parser) {
    let _ = block.rendered_html_content();
    let _ = block.inlines();
    let _ = block.resolved_context();
    let _ = block.resolved_style();
    let _ = block.id();
    let _ = block.roles();
    let _ = block.options();
    let _ = block.title();
    let _ = block.caption();
    let _ = block.number();

    if let Some(title) = block.title_content() {
        exercise_content(title, parser);
    }

    match block {
        Block::Simple(simple) => exercise_content(simple.content(), parser),
        Block::RawDelimited(raw) => exercise_content(raw.content(), parser),

        Block::Quote(quote) => {
            if let Some(content) = quote.content() {
                exercise_content(content, parser);
            }
        }

        Block::Admonition(admonition) => {
            if let Some(content) = admonition.content() {
                exercise_content(content, parser);
            }
        }

        Block::Section(section) => {
            let _ = section.section_title();
            let _ = section.section_title_inlines();
        }

        Block::Table(table) => {
            let rows = table
                .header_row()
                .into_iter()
                .chain(table.body_rows())
                .chain(table.footer_row());

            for row in rows {
                for cell in row.cells() {
                    if let TableCellContent::Simple(content) = cell.content() {
                        exercise_content(content, parser);
                    }
                }
            }
        }

        _ => {}
    }
}

fn exercise_content(content: &Content<'_>, parser: &Parser) {
    let _ = content.rendered_html();
    let _ = content.inlines();
    let _ = content.render_with(&HtmlInlineRenderer::new(), parser);
}
