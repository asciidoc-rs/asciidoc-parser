//! Converts one AsciiDoc file to embedded HTML (stdout). With `--tree`, prints
//! a compact view of the parser's block tree instead; `--standalone` renders a
//! full document; `--unsafe`/`--safe`/`--server` pick the safe mode.
use asciidoc_parser::{
    Parser, SafeMode,
    blocks::{Block, FindBlocks, IsBlock},
};

fn dump(block: &Block<'_>, depth: usize, out: &mut String) {
    let pad = "  ".repeat(depth);
    let mut line = format!("{pad}{}", block.resolved_context());
    if let Some(s) = block.declared_style() {
        line += &format!(" style={s:?}");
    }
    if let Some(id) = block.id() {
        line += &format!(" id={id:?}");
    }
    let roles = block.roles();
    if !roles.is_empty() {
        line += &format!(" roles={roles:?}");
    }
    let opts = block.options();
    if !opts.is_empty() {
        line += &format!(" opts={opts:?}");
    }
    if let Some(t) = block.title() {
        line += &format!(" title={t:?}");
    }
    if let Some(c) = block.caption() {
        line += &format!(" caption={c:?}");
    }
    match block {
        Block::Section(s) => {
            line += &format!(
                " level={} title={:?} num={:?}",
                s.level(),
                s.section_title(),
                s.section_number().map(|n| n.to_string())
            );
        }
        Block::Admonition(a) => line += &format!(" label={:?}", a.label()),
        Block::Media(m) => line += &format!(" target={:?} alt={:?}", m.resolved_target(), m.alt()),
        Block::Quote(q) => {
            line += &format!(
                " attribution={:?} cite={:?}",
                q.attribution(),
                q.citetitle()
            )
        }
        _ => {}
    }
    if let Some(c) = block.rendered_content() {
        line += &format!(" content={c:?}");
    }
    out.push_str(&line);
    out.push('\n');
    for child in block.child_blocks() {
        dump(child, depth + 1, out);
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut path = None;
    let mut tree = false;
    let mut standalone = false;
    let mut safe = SafeMode::Secure;
    for a in &args {
        match a.as_str() {
            "--tree" => tree = true,
            "--standalone" => standalone = true,
            "--unsafe" => safe = SafeMode::Unsafe,
            "--safe" => safe = SafeMode::Safe,
            "--server" => safe = SafeMode::Server,
            p => path = Some(p.to_string()),
        }
    }
    let src = std::fs::read_to_string(path.unwrap()).unwrap();
    if tree {
        let doc = Parser::default().with_safe_mode(safe).parse(&src);
        let mut out = String::new();
        if let Some(t) = doc.doctitle() {
            out += &format!("doctitle={t:?} id={:?}\n", doc.header().id());
        }
        for b in doc.child_blocks() {
            dump(b, 0, &mut out);
        }
        for w in doc.warnings() {
            out += &format!("WARN {w}\n");
        }
        print!("{out}");
    } else {
        let opts = asciidoc_html5::Options::new()
            .safe_mode(safe)
            .standalone(standalone);
        print!("{}", asciidoc_html5::convert_with(&src, &opts));
    }
}
