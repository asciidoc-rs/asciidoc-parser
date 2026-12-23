# Spec-driven development

This tool aims to show how code coverage and spec coverage are largely
similar. It generates [Codecov]-compatible coverage results by reading
Rust code containing special markers describing what parts of the
specification it covers.

CI's "Generate spec coverage" job runs it on every pull request and
uploads the output to Codecov. The paths are hard-coded relative to this
directory, so run it from here with `cargo run`; it prints the report to
standard output. It is written for this repository only.

[Codecov]: https://codecov.io
