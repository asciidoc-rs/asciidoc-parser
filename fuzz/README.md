# Fuzz targets for `asciidoc-parser`

These are [cargo-fuzz] (libFuzzer) targets for the parser. The crate is kept
out of the main workspace (it declares its own `[workspace]`), so
`cargo test --workspace` and the rest of CI on stable never build it.

| Target    | What it does |
|-----------|--------------|
| `parse`   | Parses arbitrary UTF-8 with `Parser::default()` and reads every warning. |
| `render`  | Parses, then walks every block, including the nested documents of AsciiDoc table cells. It forces every piece of inline content through `rendered_html()` and a fresh `render_with()` fold, and formats the whole document with `Debug`. |
| `include` | Runs the preprocessor with an `IncludeFileHandler` that serves fuzzer-chosen files, under a fuzzer-chosen `SafeMode`. The first input byte picks the safe mode. The rest is split on NUL: the first piece is the document and the others are the files an `include::` target can resolve to, chosen by a hash of the target name. A file whose content is just `!` resolves as not found. |

A panic, a stack overflow, an out-of-memory, or a timeout is a finding.

## Setup

```sh
rustup toolchain install nightly
cargo install cargo-fuzz --locked
```

## Seed corpus

`seed_corpus.py` builds the seed corpora into `corpus/<target>/` (which is not
checked in). It uses every `.adoc` file under `ref/` and every string literal
the crate's own tests pass to `.parse(…)`. Re-running it is safe: seeds are
named by content hash, so entries the fuzzer added are left alone.

```sh
cd fuzz
python3 seed_corpus.py
```

## Running

Run one target at a time, from the `fuzz/` directory, with the AsciiDoc token
dictionary and memory limits:

```sh
cargo +nightly fuzz run parse corpus/parse -- \
  -dict=asciidoc.dict -max_total_time=600 -timeout=10 \
  -rss_limit_mb=1024 -malloc_limit_mb=1024 -max_len=16384
```

Substitute `render` or `include` for `parse` to run the other targets.
`-timeout` turns super-linear parse time into a finding, so keep it short.
Avoid high `-fork`/`-jobs` counts: each worker uses several hundred megabytes
under AddressSanitizer.

Findings are written to `artifacts/<target>/`. To reproduce one, or to shrink
it:

```sh
cargo +nightly fuzz run parse artifacts/parse/crash-…
cargo +nightly fuzz tmin parse artifacts/parse/crash-…
```

A fixed finding gets a regression test in the parser crate that cites its
GitHub issue.

## Known open findings

These are filed but not yet fixed, so the targets can still report them:

* [#1443] — includes can expand exponentially before `max-include-depth`
  stops them. The `include` target caps the depth at 6 so this does not end
  every run.
* [#1444] — a huge column count in `cols` (e.g. `cols="88888881"`) allocates
  unbounded memory. Both `parse` and `render` can report it as an
  out-of-memory.

[#1443]: https://github.com/asciidoc-rs/asciidoc-parser/issues/1443
[#1444]: https://github.com/asciidoc-rs/asciidoc-parser/issues/1444

## CI

`.github/workflows/fuzz.yml` runs each target for five minutes every week, and
on demand from the Actions tab. It never runs on pull requests.

[cargo-fuzz]: https://rust-fuzz.github.io/book/cargo-fuzz.html
