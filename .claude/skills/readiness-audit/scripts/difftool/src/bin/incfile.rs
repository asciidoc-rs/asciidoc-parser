//! `incfile [--safe|--server|--unsafe] <path>`: convert a file on disk (so
//! that `include::` directives are resolved by asciidoc-html5's file handler).
use asciidoc_parser::SafeMode;

fn main() {
    let mut safe = SafeMode::Unsafe;
    let mut path = None;
    for a in std::env::args().skip(1) {
        match a.as_str() {
            "--unsafe" => safe = SafeMode::Unsafe,
            "--safe" => safe = SafeMode::Safe,
            "--server" => safe = SafeMode::Server,
            p => path = Some(p.to_string()),
        }
    }
    let opts = asciidoc_html5::Options::new()
        .safe_mode(safe)
        .standalone(false);
    match asciidoc_html5::convert_file_with(path.unwrap(), &opts) {
        Ok(html) => print!("{html}"),
        Err(e) => println!("ERROR: {e}"),
    }
}
