# Writing new probes

A probe is the smallest input that exercises one construct in one situation. A probe file holds a few
dozen of them (`pairs.py --help` describes the format), and `pairs.py` prints only the ones on which the
two implementations disagree. New findings come from breadth: a few hundred probes per area, biased toward
what real documents contain.

## Contents

1. Areas
2. What found the most last time
3. Working through a batch
4. Brief for a sub-agent

## 1. Areas

Split the work along these lines. Each has a seed file in `probes/` showing the style.

| Area | Covers |
| --- | --- |
| Blocks | paragraphs and their styles, delimited blocks, admonitions, quotes and verses, listing/source/literal/pass, media macros, block metadata (titles, anchors, attribute lines, options, roles), captions and numbering, `subs` |
| Lists and tables | unordered, ordered, description, callout and checklist items; continuation and nesting; `cols` specs, cell specs and styles, separators and formats (PSV, CSV, DSV), nested tables, header/footer rows |
| Inline | quotes (constrained and unconstrained), passthroughs, attribute references and counters, replacements, links and URLs, cross references, images and icons, footnotes, index terms, UI macros, escapes |
| Document | header (title, author and revision lines, attribute entries), built-in attributes, sections and IDs, numbering, special sections, TOC, preamble, conditionals (`ifdef`, `ifndef`, `ifeval`), comments at every position |
| Includes | `include::` with `lines`, `tags`, `indent`, `leveloffset`, `encoding`, `opts=optional`; missing and unreadable files; nested and recursive includes; relative paths; non-AsciiDoc files. Use `incpairs.py` |
| Line normalization | trailing spaces and tabs on every kind of line, tab-only and space-only lines, CRLF, a BOM, a missing final newline, form feeds and other odd whitespace |
| Escaping | `<`, `>`, `&`, `"` in every place text reaches an HTML attribute or element: IDs, roles, targets, reftext, captions, attribution, link attributes, alt text, author fields |

## 2. What found the most last time

The corpus (the inputs the tests already contain) agrees with Asciidoctor almost everywhere, because the
tests were written from Asciidoctor's own suite. The divergences were in what the suite does not exercise:

- **Line endings and trailing whitespace.** Asciidoctor right-strips every line and drops carriage
  returns before it parses anything. Put a trailing space or tab after each kind of line: delimiters,
  directives (`endif::[]␠` once dropped the rest of a document), block macros, attribute entries, list
  markers, table delimiters. Run every set again with `--crlf-self`, which lists the probes the crate
  converts differently as a CRLF document.
- **A construct directly next to another one**, with no blank line between: a table or callout list right
  after a list item, a block attribute line after a paragraph, a comment line or block before the document
  title or between metadata lines and their block.
- **Ordinary prose that looks like syntax**: `C++` in an attribute value, `<<` and `>>` in a sentence,
  a version number or a dot in an image's alt text, `--` at the end of a word, an apostrophe next to an
  accented letter, a URL inside link text.
- **The same feature through each of its forms.** A title given as `.Title`, as `title=` on the attribute
  line, and as `title=` inside a block macro's brackets. A style applied to a paragraph and to a delimited
  block. `subs=` with a `+`/`-` modifier on each block type.
- **First and last positions**: the first line of a table cell, the first line of the document, the last
  line of a container, a row that wraps across lines.
- **Ordering effects**: IDs for duplicate titles, footnote and counter numbering, attributes defined after
  they are used, attribute values that themselves contain markup or references.
- **Non-ASCII text** adjacent to formatting marks and in IDs.

Fuzz-like input (random punctuation, deeply malformed nesting) found little that mattered and a lot that
was Asciidoctor mis-nesting its own output. Favor what an author would plausibly type.

## 3. Working through a batch

1. Write 30 to 50 probes on one theme into `probes_<area>_<n>.txt` in the work directory. Include a
   control or two that should match, so a broken probe file is obvious.
2. `python3 pairs.py probes_<area>_<n>.txt`. Read each `DIFF`.
3. For a real difference, vary the probe to find its boundary: which line, which character, which
   neighboring construct makes it appear. The boundary usually names the cause.
4. `python3 repro.py --tree --probe FILE LABEL` to attribute it to the parser or the converter.
5. Check that it is not out of scope, not deliberate, and not already filed (a `grep` of `tracker/` for
   the construct, `references/known-differences.md`, a `grep` of the crate's tests for the construct).
6. Keep the confirmed minimal repros in a `probes_<area>_final.txt`, one probe per finding, labelled with
   what it shows.

When Asciidoctor's result looks wrong, read its source before deciding (`gem contents asciidoctor`
lists the files; `parser.rb`, `substitutors.rb`, `reader.rb` and `rx.rb` hold most of the answers).

## 4. Brief for a sub-agent

Fill in the bracketed parts. The agent starts with no context, so give it all of this.

```
Differential probing: asciidoc-parser against Asciidoctor [version]

The Rust crate `asciidoc-parser` (in `parser/` of the repository at [repo path]) aims to parse AsciiDoc
the way Ruby Asciidoctor [version] does. We are looking for unintentional differences in output before a
release. Your area: [area, and the list of constructs from the table above].

The harness is already built in [workdir]. Do not rebuild or change it.
- `python3 pairs.py <probes-file>` runs each probe through both implementations and prints the ones whose
  HTML differs. `python3 pairs.py --help` describes the probe file format, including how to spell trailing
  whitespace and invisible characters. Add `--crlf` to run the probes as CRLF documents, or `--crlf-self`
  to list the probes the crate converts differently as CRLF than as LF.
- `python3 repro.py --tree --probe <file> <label>` prints both outputs and the parser's own block tree.
  If the tree already carries the right information and only the HTML differs, the difference belongs to
  the converter (asciidoc-html5), not the parser. Report converter-only differences in one line each.
- [for the includes area] `python3 incpairs.py <file>` runs multi-file probes; see its `--help`.
- Asciidoctor's source is installed; `gem contents asciidoctor` lists it. Read it when you need to know
  why Asciidoctor does something.

Write probe files as [workdir]/probes_[area]_N.txt. Read [workdir]/probes/[seed file] first for the style.
Read [skill path]/references/probe-brief.md section 2 for the kinds of input that paid off before.
Do not edit anything in the repository, do not run git commands that change state, and do not create
GitHub issues or comments.

Do not report:
- features the README lists under "No planned support" ([paste the current list]);
- the differences in [skill path]/references/known-differences.md;
- anything already in the tracker: [workdir]/known_issues.tsv has every issue's number, state and title,
  and [workdir]/tracker/ has the text of each; grep it for the construct, because minor differences are
  filed inside batch issues. If you find a difference that matches a CLOSED issue, do report it, and say
  which issue.

Return a compact list for another agent to consume. For each confirmed parser-level difference:
- a short title;
- the minimal AsciiDoc repro, verified by re-running it through pairs.py just before you report;
- Asciidoctor's output and the crate's, trimmed to the lines that differ;
- one line on why Asciidoctor behaves that way, with file and method, if you looked it up;
- whether the crate's tests or comments mark the behavior as deliberate (give path:line) or it looks
  accidental;
- how likely an ordinary document is to hit it.
Then one line listing converter-only differences. Save the confirmed repros as
[workdir]/probes_[area]_final.txt. If the area matches everywhere you looked, say so and say what you
covered. Aim for 150 or more probes, favoring constructs real documents use.
```

When the reports come back, run each `probes_<area>_final.txt` yourself and check the attribution of
every item with `repro.py --tree` before it goes into the report. In the first audit every agent repro
reproduced, yet some parser-or-converter calls, the agents' and the main session's alike, turned out wrong
after the issues were filed.
