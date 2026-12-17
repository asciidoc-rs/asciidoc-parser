# Security policy

## Reporting a vulnerability

**Please do not report security vulnerabilities through public GitHub issues, pull requests, or discussions.**

Instead, report them privately through GitHub's private vulnerability reporting: open the repository's [**Security** tab](https://github.com/asciidoc-rs/asciidoc-parser/security) and choose **Report a vulnerability**. If that link doesn't work for you, go to [this direct form](https://github.com/asciidoc-rs/asciidoc-parser/security/advisories/new).

Helpful details to include:

* The crate version (or commit) you tested.
* The `SafeMode` and any parser options (such as intrinsic attributes or file handlers) involved.
* A minimal AsciiDoc input that reproduces the problem, and the output or behavior you observed.
* What you think the impact is.

This is a personal project maintained on a best-effort basis. I'll acknowledge your report, keep you informed as I work on a fix, and credit you in the published advisory unless you'd prefer otherwise. Please give me a reasonable chance to release a fix before disclosing the issue publicly.

## Supported versions

Until 1.0, security fixes are made on the latest release only; there are no backports to older 0.x minor versions. Please upgrade to the newest published version of [`asciidoc-parser`](https://crates.io/crates/asciidoc-parser) before reporting.

## What counts as a vulnerability

Examples of issues that are in scope:

* **Unescaped output beyond the by-design mechanisms** — markup in a link, cross-reference, image, footnote, anchor, or similar construct that reaches the rendered HTML unescaped, or a way around the crate's rejection of dangerous link schemes (such as `javascript:`).
* **Safe-mode bypasses** — a document changing an attribute that only the API may set (such as `allow-uri-read`, `max-include-depth`, or the include budgets), or causing an include, URI read, or similar access that its `SafeMode` should prevent.
* **Denial of service on untrusted input** — a panic, a process abort, or super-linear time or memory use triggered by a small document. Known performance problems are tracked in public issues; please check those before reporting.

## What is not a vulnerability

These behaviors are intentional and documented:

* **Raw HTML from attribute references and passthroughs.** Like Ruby Asciidoctor, AsciiDoc deliberately lets a document emit raw HTML through attribute references (`{name}`) and passthroughs (`+++…+++`, `pass:[…]`, and pass blocks). The built-in HTML renderer is not a sanitizer, and no `SafeMode` changes that. If you serve HTML rendered from untrusted input, you must sanitize it; see [Security: rendering untrusted input](README.md#security-rendering-untrusted-input) in the README.
* **File-system path confinement.** This crate does not resolve or read files itself, and it does not confine include or image paths to a directory. That is the job of the `IncludeFileHandler`, `DocinfoFileHandler`, `ImageFileHandler`, and `SvgFileHandler` implementations you provide; see the `SafeMode` documentation.
* **Behavior that matches Ruby Asciidoctor in the same safe mode**, such as `SafeMode::Safe` exposing the user's home directory through the `user-home` attribute.
