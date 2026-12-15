use asciidoc_parser::Parser;
use codspeed_criterion_compat::{Criterion, black_box, criterion_group, criterion_main};

const BENCH_NAME: &str = "dangling block attributes";

// A long run of block attribute lines with no block below them. Each line of
// the run is read as a paragraph in turn, and the metadata from the next line
// on dangles in the same way. This shape previously parsed in super-linear
// time: the rest of the run was scanned and its attribute lines merged again
// for every line, and each merge re-encoded the accumulated shorthand. The
// bench guards that the dangling-metadata and attribute-merge paths stay
// linear.
const LINE_COUNT: usize = 4000;

pub fn perf(c: &mut Criterion) {
    let mut parse_text = String::from(".T\n// c\n");
    parse_text.push_str(&"[.r]\n".repeat(LINE_COUNT));

    c.bench_function(BENCH_NAME, |b| {
        b.iter(|| Parser::default().parse(black_box(parse_text.as_str())))
    });
}

criterion_group!(benches, perf);
criterion_main!(benches);
