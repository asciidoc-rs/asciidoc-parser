# Asciidoctor reference test suite

This directory vendors test files from
[Asciidoctor](https://github.com/asciidoctor/asciidoctor), the reference
Ruby implementation of the AsciiDoc language, so that `asciidoc-parser` can be
validated against Asciidoctor's own behavior using this repository's
spec-driven-development coverage tooling (see `sdd/`).

The full Asciidoctor test suite is vendored under `test/`: all 24 `*_test.rb`
files plus `test_helper.rb`. Each file is covered line-by-line by a matching
Rust test module under `parser/src/tests/asciidoctor_rb/`, so the `sdd` tool
can report exactly which lines of the Ruby suite are verified. Ruby tests for
behavior outside the parser's scope (such as DocBook output, or HTML that only
a converter produces) are reproduced in `non_normative!` blocks and count as
not verified.

The vendored files are unmodified copies of their upstream originals, taken from
Asciidoctor **v2.0.26**.

Asciidoctor is distributed under the MIT License; see [`LICENSE`](LICENSE).
