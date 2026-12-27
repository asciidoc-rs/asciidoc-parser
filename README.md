<p align="center">
  <a href="https://asciidoc-rs.org"><img src="https://raw.githubusercontent.com/asciidoc-rs/asciidoc-parser/main/docs/images/asciidoc-rs-wordmark.png" alt="asciidoc-rs.org" width="557"></a>
</p>

# AsciiDoc parser for Rust

[![CI](https://github.com/asciidoc-rs/asciidoc-parser/actions/workflows/ci.yml/badge.svg)](https://github.com/asciidoc-rs/asciidoc-parser/actions/workflows/ci.yml) [![Latest Version](https://img.shields.io/crates/v/asciidoc-parser.svg)](https://crates.io/crates/asciidoc-parser) [![docs.rs](https://img.shields.io/docsrs/asciidoc-parser)](https://docs.rs/asciidoc-parser/) [![Codecov](https://codecov.io/gh/asciidoc-rs/asciidoc-parser/graph/badge.svg?token=ULDZN1IUR9)](https://codecov.io/gh/asciidoc-rs/asciidoc-parser) [![CodSpeed](https://img.shields.io/endpoint?url=https://codspeed.io/badge.json)](https://codspeed.io/asciidoc-rs/asciidoc-parser)

This is a semantic parser for the [AsciiDoc language](https://docs.asciidoctor.org/asciidoc/latest/) written in the [Rust](https://rust-lang.org) language.

This crate has been feature-complete since version 0.25.0 (July 2026). It is heavily tested and ready to be used.

Now that the core is in place, I’ll be building the downstream projects described below. Expect the API to evolve slightly in the coming months as those projects mature. I do expect to publish a mature (1.0) release within the year.

## Quick start

Parse a document with [`Parser::parse`](https://docs.rs/asciidoc-parser/latest/asciidoc_parser/parser/struct.Parser.html#method.parse), then walk its blocks with the [`FindBlocks`](https://docs.rs/asciidoc-parser/latest/asciidoc_parser/blocks/trait.FindBlocks.html) and [`IsBlock`](https://docs.rs/asciidoc-parser/latest/asciidoc_parser/blocks/trait.IsBlock.html) traits. Each block’s inline content is rendered to HTML as part of the parse:

```rust
use asciidoc_parser::{
    Parser,
    blocks::{Block, FindBlocks, IsBlock},
};

let doc = Parser::default().parse(
    "= My Document\n\
     \n\
     == Introduction\n\
     \n\
     Hello, *world*!\n",
);

assert_eq!(doc.doctitle(), Some("My Document"));

// Walk every block in document order.
let mut outline = vec![];
for block in doc.descendant_blocks() {
    match block {
        Block::Section(section) => outline.push(format!("section: {}", section.section_title())),
        other => {
            if let Some(text) = other.rendered_content() {
                outline.push(format!("{}: {text}", other.resolved_context()));
            }
        }
    }
}

assert_eq!(
    outline,
    [
        "section: Introduction",
        "paragraph: Hello, <strong>world</strong>!",
    ]
);

// Any UTF-8 string is a valid AsciiDoc document, so a parse never fails;
// questionable input is reported as warnings instead.
assert_eq!(doc.warnings().count(), 0);
```

The crate renders _inline_ content (the text inside each block) to HTML; assembling those renderings into block-level and document-level markup is up to the caller. To target a format other than HTML, implement [`InlineRenderer`](https://docs.rs/asciidoc-parser/latest/asciidoc_parser/parser/trait.InlineRenderer.html); to supply the content of `include::` directives, implement [`IncludeFileHandler`](https://docs.rs/asciidoc-parser/latest/asciidoc_parser/parser/trait.IncludeFileHandler.html). Both traits’ documentation includes a worked example.

## Security: rendering untrusted input

**If you render AsciiDoc from an untrusted source to HTML that is then served to other users, you must run the rendered HTML through an HTML sanitizer (such as [`ammonia`](https://crates.io/crates/ammonia)) before serving it.**

The HTML renderer in this crate is _not_ an HTML sanitizer. Like Ruby Asciidoctor, the AsciiDoc language intentionally allows a document to emit raw, unescaped HTML into the output. Two mechanisms do this **by design**:

* **Attribute-reference substitution.** Attribute substitution runs _after_ special-character escaping, so a reference inserts the attribute’s value without escaping it again. The value of a plain attribute entry was already escaped when the entry was read, so `:x: <script>alert(1)</script>` shows the tag as text. But a value that was never escaped is live: one that the entry wraps in `pass:[…]`, or one that the host application sets through the API. A document that sets `:x: pass:[<script>alert(1)</script>]` and then references `{x}` emits a live `<script>` element.
* **Passthroughs.** The passthrough forms (`+++…+++`, `pass:[…]`, and the `pass` block) re-emit their content verbatim, bypassing escaping — that is their entire purpose.

Both mechanisms are visible in the parsed inline tree, not just in the rendered string: each one's unescaped bytes are carried by an [`InlineNode::Raw`](https://docs.rs/asciidoc-parser/latest/asciidoc_parser/inlines/enum.InlineNode.html) node, tagged with the [`RawOrigin`](https://docs.rs/asciidoc-parser/latest/asciidoc_parser/inlines/enum.RawOrigin.html) that produced it (`Passthrough` or `Substitution`). Code that needs to identify exactly which spans came from one of these two by-design mechanisms — rather than from ordinary escaped text — can walk [`Content::inlines()`](https://docs.rs/asciidoc-parser/latest/asciidoc_parser/content/struct.Content.html#method.inlines), the read-only view of that tree, and match on `InlineNode::Raw`'s `origin` field directly. `RawOrigin` is `#[non_exhaustive]`, so such a match needs a catch-all arm; the origin is provenance rather than a safety verdict, so that arm should treat an unrecognized origin as raw output it cannot vouch for (as it would `Substitution`), never skip it. (Whether a `Raw` node's bytes are actually emitted unescaped is decided by its `form` field: `RawForm::AsIs` is emitted verbatim, while `RawForm::Escaped`, used by `++…++` and `$$…$$`, is escaped like ordinary text.) (`Content::render_with`'s fold writes a `Raw` node's bytes straight through without passing the node or its origin to the [`InlineRenderer`](https://docs.rs/asciidoc-parser/latest/asciidoc_parser/parser/trait.InlineRenderer.html) it is given, so that seam alone does not expose this distinction.)

This behavior is faithful to Ruby Asciidoctor and is not a defect in this crate; it is a fundamental property of the language. It means that **rendered HTML from untrusted AsciiDoc cannot safely be served to other users without a post-rendering sanitization pass.**

Note that the [safe mode](https://docs.asciidoctor.org/asciidoc/latest/safe-modes/) (see [`SafeMode`](https://docs.rs/asciidoc-parser/latest/asciidoc_parser/parser/enum.SafeMode.html)) does **not** address this. Safe mode governs how far a document may reach outside of itself (file-system access, includes, and certain macros); it does not escape or sanitize the rendered HTML output.

### Resource limits

Attribute references can amplify a small document into a much larger output. To bound this, every safe mode except `SafeMode::Unsafe` caps each resolved attribute value at 4096 bytes by default (the `max-attribute-value-size` attribute). Ruby Asciidoctor applies that default only in `Secure` mode; this crate also applies it in `Safe` and `Server`, because without it a few hundred bytes of nested attribute entries (`:a1: {a0}{a0}{a0}{a0}`, `:a2: {a1}{a1}{a1}{a1}`, …) expand exponentially and can exhaust memory.

**Under `SafeMode::Unsafe` there is no cap**, so only use `Unsafe` for trusted input, or set an explicit limit with `Parser::with_intrinsic_attribute("max-attribute-value-size", …, ModificationContext::ApiOnly)`.

Even with the cap, amplification is still *linear*: each reference to a capped attribute can emit up to 4096 bytes, so a document consisting of many references to one large attribute produces output several hundred times the size of its input. To bound that too, the total number of bytes attribute references may splice into one document is capped at 64 MiB by default, in every safe mode (the `max-attribute-expansion-size` attribute, API-only). Once a document reaches it, that reference and every later one is left as literal text (`{name}`) and the document carries one `MaxAttributeExpansionExceeded` warning. Asciidoctor has no such limit. A service can lower it with `Parser::with_intrinsic_attribute("max-attribute-expansion-size", …, ModificationContext::ApiOnly)`, or remove it by unsetting the attribute.

Parsing still costs memory several times the size of what it expands, so a service that parses untrusted AsciiDoc should also limit the size of the input it accepts, and lower `max-attribute-expansion-size` (and, if needed, `max-attribute-value-size`) to suit its memory budget.

## Stability and versioning

This crate follows [Semantic Versioning](https://semver.org/spec/v2.0.0.html). Until 1.0.0, a breaking change increments the minor version (0.x.0) and anything else increments the patch version (0.x.y), as [`CHANGELOG.md`](https://github.com/asciidoc-rs/asciidoc-parser/blob/main/CHANGELOG.md) describes. From 1.0.0 on, the rules below apply.

The goal of this crate is to parse AsciiDoc the way [Asciidoctor](https://asciidoctor.org) does. Most releases fix a difference from Asciidoctor or the language description for some input, so the semver promise covers the _Rust API_, not the parse result for any particular document.

**Covered by semver (a breaking change needs a major version):**

* The public Rust API: the names, signatures and trait implementations of public items, as defined by the [Cargo SemVer reference](https://doc.rust-lang.org/cargo/reference/semver.html). Enums marked `#[non_exhaustive]` (including `WarningKind`, `WarningSeverity` and `InlineNode`) can gain variants in a minor release; match them with a `_ =>` arm. Structs and enum variants individually marked `#[non_exhaustive]` can gain fields in a minor release; use `..` when destructuring them.
* The default safe mode, `SafeMode::Secure`. A release will not make the default less restrictive.
* The names of the API-only resource-limit attributes (`max-attribute-value-size`, `max-attribute-expansion-size`, `max-include-depth`, `max-include-count`, `max-include-size` and `max-block-nesting`) and the fact that a document cannot raise them itself. A limit will not be removed, or turned off by default, outside a major release.

**Not covered by semver:**

* **Parse output.** The block tree, the inline tree and the rendered HTML for a given input can change in a patch release when the change brings the crate closer to Asciidoctor or the AsciiDoc language description. If you snapshot output, expect those snapshots to change between patch releases. A change that is not a parity fix (for example, a change to one of the crate's deliberate divergences from Asciidoctor) is made in a minor release and listed under "Behavior changes" in the changelog.
* **Warnings.** A document may start or stop producing a given warning in a patch release, for the same reason. The severity of an existing `WarningKind` can change in a minor release, listed in the changelog. Within one release a type's severity is fixed (it does not vary from one occurrence to another), which is what its documentation means by "intrinsic"; it is not frozen across releases. New `WarningKind` variants arrive in minor releases.
* **Resource-limit default values.** The default value of each limit above can be raised or lowered in a minor release, listed in the changelog, and a new limit can be added in a minor release. Hosts that depend on a particular value should set it explicitly with `Parser::with_intrinsic_attribute`.
* **Text formats.** The exact HTML produced by `HtmlInlineRenderer` follows the parse-output rule above. The `Display` text of `WarningKind` (its message) can be reworded in any release; match on the variant rather than the message. `Debug` output is never stable.

**Asciidoctor version.** The crate tracks one Asciidoctor release (currently 2.0.26, reported as the `asciidoctor-version` attribute). Moving to a newer Asciidoctor release is a minor version change. Output changes that come with it follow the parse-output rule; any Rust API break it needs follows the usual major-version rule.

**Minimum supported Rust version (MSRV).** The MSRV is set by `rust-version` in `Cargo.toml` (currently 1.97.0) and is tested in CI. After 1.0.0, raising the MSRV is a minor version change, never a patch, and the new MSRV will be at least two minor versions behind the current stable Rust release. For example, when the current stable release is Rust 1.100, the MSRV can be raised to 1.98 at the latest.

## Why do this?

Most of all this is a fun project that exercises different architectural and project design skills from my [day job](https://opensource.contentauthenticity.org). As part of that work, I write [technical standards for the Creator Assertions Working Group](https://cawg.io/specs/) in Asciidoc and [Antora](https://antora.org).

There are a few projects that I’m now starting to build that depend on the parser:

* A version of Antora that highlights differences between versions of a spec/document, as in version to version or proposed updates in a pull request.
* A version of Antora or similar that shows what portions of a spec are tested/completed/known good. (See the following section on “spec-driven development.”)
* A version of [Zola](https://getzola.org), the static site generator that I use for most of my web sites, that accepts Asciidoc formatted text as input. (See [Project proposal: Asciidoc support in Zola](https://zola.discourse.group/t/project-proposal-asciidoc-support-in-zola/2867).)

## Spec-driven coverage

I value high code coverage. Code coverage for this crate is now extremely high (99.5%). But it’s not just code that I’m covering.

In this project, I also employ a technique I call **“spec-driven development.”** Since I started, that phrase has taken on a different and now more widely used meaning — [writing a structured specification up front so that an AI coding agent can implement it](https://github.blog/ai-and-ml/generative-ai/spec-driven-development-with-ai-get-started-with-a-new-open-source-toolkit/), as popularized by tooling such as [GitHub’s Spec Kit](https://github.com/github/spec-kit). That is _not_ what I mean here. In my sense the specification already exists — it’s the AsciiDoc language description — and I’m driving the implementation _toward_ it: not only am I monitoring [coverage of the _code_](https://app.codecov.io/gh/asciidoc-rs/asciidoc-parser/tree/main/parser%2Fsrc) but also [coverage of the _spec_](https://app.codecov.io/gh/asciidoc-rs/asciidoc-parser/tree/main/ref%2Fasciidoc-lang%2Fdocs%2Fmodules).

I’ve read the language definition and Asciidoctor’s extensive test suite page-by-page, line-by-line, and written tests to verify that this implementation matches the specification(*) and Asciidoctor’s behavior. This slowed progress considerably, but I believe it has resulted in an implementation that is far more solid than it would otherwise be.

(*) Yes, I’m aware that the Asciidoc language authors consider this a “language description,” not a specification. I’m splitting the difference here.

## Extensions

Extensions — custom block, block macro, inline macro, and similar processors, as provided by the [Ruby implementation of Asciidoctor](https://github.com/asciidoctor/asciidoctor) — are not planned for the 1.0 release of this crate. They may be added in a subsequent version.

## No planned support for some AsciiDoc features

The following features are supported in the [Ruby implementation of Asciidoctor](https://github.com/asciidoctor/asciidoctor), on which this project is based, but are not supported — and will likely never be supported — in this crate:

* Parsing UTF-16 content is not supported. (UTF-16 documents must be re-encoded to UTF-8 prior to parsing with this crate.)
* [Document types](https://docs.asciidoctor.org/asciidoc/latest/document/doctype/) other than `article` are not supported. Specifically, features which are enabled for the `book` doctype are not supported. These include [book parts](https://docs.asciidoctor.org/asciidoc/latest/sections/parts/) — level-0 section headings in the document body, which are reported via `WarningKind::Level0SectionHeadingNotSupported` (see [#800](https://github.com/asciidoc-rs/asciidoc-parser/issues/800)) — and the `partintro` block style that goes with them (see [#794](https://github.com/asciidoc-rs/asciidoc-parser/issues/794)). A few behaviors that Asciidoctor gates on the `book` doctype are nonetheless implemented incidentally; they should not be relied upon.
* The document attribute [`compat-mode`](https://docs.asciidoctor.org/asciidoctor/latest/migrate/asciidoc-py/#compatibility-mode) is not supported.
* The legacy two-line (or _setext_) heading syntax — a line of title text underlined by a row of `=` or `-` characters — is not supported. It is not part of the [AsciiDoc language description](https://docs.asciidoctor.org/asciidoc/latest/), which defines only the single-line (ATX) form (`= Document Title`, `== Section Title`); only that form is recognized.
* The parser has built-in support for HTML5 rendering similar to what is provided in Asciidoctor. Other back ends could be supported by other crates by implementing the `InlineRenderer` trait and folding each block's inline content through it with `Content::render_with`. That trait is an _inline_ seam: assembling the resulting inline renderings into blocks and into a document is the back end's own job. Such back ends will not be directly supported in this crate.
* Setting document attributes via the [inline attribute entry syntax](https://docs.asciidoctor.org/asciidoc/latest/attributes/inline-attribute-entries/) (`{set:name:value}` / `{set:name!}`) is not supported. (Note that this syntax is discouraged and may eventually be removed from the AsciiDoc language documentation.) As a consequence, per-cell table background colors set via the `{set:cellbgcolor:...}` document attribute are also not supported.
* [Retrieving include file content via URL](https://docs.asciidoctor.org/asciidoc/latest/directives/include-uri/) is not directly supported. An implementation could implement the [`IncludeFileHandler`](https://docs.rs/asciidoc-parser/latest/asciidoc_parser/parser/trait.IncludeFileHandler.html) trait to provide that behavior.
* The [shorthand menu syntax](https://docs.asciidoctor.org/asciidoc/latest/macros/ui-macros/) (`"File > Save"`) is not supported. Per the AsciiDoc language documentation, it is not on a standards track, so only the `menu:` macro form is implemented. (The `kbd:`, `btn:`, and `menu:` UI macros themselves _are_ supported.)

## Licenses

The `asciidoc-parser` crate is distributed under the terms of both the MIT license and the Apache License (Version 2.0).

See [LICENSE-APACHE](./LICENSE-APACHE) and [LICENSE-MIT](./LICENSE-MIT).

Note that some components and dependent crates may be licensed under different terms; please check the license terms for each crate and component for details.

IMPORTANT: This project is a personal project; it is known to my team at Adobe, but it is not an officially-sponsored project in any way.

### License for AsciiDoc language materials

IMPORTANT: This repository contains a snapshot of the AsciiDoc language description which comes with its own license terms. It is not the purpose of _this_ repository to supplant or replace that description; these documents are here as part of tooling to ensure that this crate follows the language description as closely as possible. Please consult [AsciiDoc Language @ Eclipse GitLab](https://gitlab.eclipse.org/eclipse/asciidoc-lang/asciidoc-lang) for the official language description.

The snapshot lives in [`ref/asciidoc-lang`](./ref/asciidoc-lang); see [`ref/asciidoc-lang/README.md`](./ref/asciidoc-lang/README.md) for the exact upstream commit it was taken from and how to refresh it.

The following applies to content in the `ref/asciidoc-lang/docs` folder:

> The user documentation for the AsciiDoc Language, located in the docs/ folder, is made available under the terms of a [Creative Commons Attribution 4.0 International License](https://creativecommons.org/licenses/by/4.0/) (CC-BY-4.0).

The AsciiDoc Language project as a whole is made available under the terms of the Eclipse Public License v 2.0 (EPL-2.0). See the [project LICENSE](https://gitlab.eclipse.org/eclipse/asciidoc-lang/asciidoc-lang/-/blob/main/LICENSE) for the full license text.
