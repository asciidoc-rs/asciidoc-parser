use asciidoc_parser::Parser;
use codspeed_criterion_compat::{Criterion, black_box, criterion_group, criterion_main};

const BENCH_NAME: &str = "unclosed quote marks";

// A long paragraph of constrained quote openers (`*a `) none of which is ever
// closed. This shape previously parsed in O(n²) time: every opener handed the
// regex engine an anchored attempt whose lazy body swept to the end of the
// paragraph before failing. The bench guards that the quotes step's candidate
// scan stays linear.
const OPENER_COUNT: usize = 10_000;

pub fn perf(c: &mut Criterion) {
    let parse_text = "*a ".repeat(OPENER_COUNT);

    c.bench_function(BENCH_NAME, |b| {
        b.iter(|| Parser::default().parse(black_box(parse_text.as_str())))
    });
}

criterion_group!(benches, perf);
criterion_main!(benches);
