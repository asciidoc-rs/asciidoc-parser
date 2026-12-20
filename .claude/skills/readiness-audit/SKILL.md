---
name: readiness-audit
description: Audit the asciidoc-parser crate for release readiness. Finds leftover to-do items, commented-out code, ignored tests, stale docs, and unintentional differences from Ruby Asciidoctor's output (by differential testing against the reference release), then reports them and, when asked, files them as issues. Use this whenever the user asks to review or audit the crate before a release (1.0 or any other), asks whether it is ready to ship, wants divergences, incompatibilities or parity gaps with Asciidoctor found, wants the crate's HTML compared with Asciidoctor's, wants an earlier audit re-run, wants to know whether divergence issues that were filed are really fixed, or wants the crate checked against a new Asciidoctor release (the "Track Asciidoctor X.Y.Z for parity" issues). Use it even when the request names only one of those parts.
---

# Release-readiness audit

The audit answers four questions:

1. **To-do items**: are there markers, `todo!()` calls or documented gaps in the public API?
2. **Commented-out code**: is there disabled code or leftover debug output?
3. **Ignored tests**: is any test ignored for a reason other than a deliberate, documented one?
4. **Unintentional divergences from Asciidoctor**: on which inputs do this crate and the reference Ruby
   implementation produce different output without anyone having decided that they should?

Questions 1 to 3 are quick scans plus judgment. Question 4 is most of the work: a differential test that
runs thousands of inputs through both implementations and explains each difference.

The deliverable is a report. Filing issues is a separate step that happens when the user asks for it.

## Ground rules, and why

- **Leave the repository untouched.** The audit measures; it does not fix. Tooling, corpora and drafts go in
  a work directory outside the checkout, so the tree stays clean and nothing collides with sessions that
  are fixing earlier findings at the same time. Builds and test runs that write only to the gitignored
  `target/` are fine.
- **A divergence is a minimal input plus both outputs, re-run just before you report it.** Repros get
  edited for readability and fixes land while you work; `mkissue.py` refuses to write a draft whose repro
  no longer differs, for that reason.
- **Attribute every difference before you report it.** The HTML comes from `asciidoc-html5`, a separate
  converter crate layered on this parser. If the parser's block tree already holds what Asciidoctor's
  document model holds and only the HTML differs, the finding belongs to the converter. In the first
  audit several findings were filed against the parser and had to be corrected in public because this
  check was skipped. `repro.py --tree` shows the tree.
- **"Unintentional" is the filter.** Three kinds of difference are not findings: features the README lists
  under "No planned support"; behavior that a test or comment in the crate pins as a deliberate choice;
  and the entries in `references/known-differences.md`. Hardening (rejecting `javascript:` links, extra
  escaping, resource limits) is deliberate too.
- **Check the tracker before calling something new.** Many divergences are already filed. One that is
  filed, closed, and still reproduces is a finding of its own.
- **Publishing is the user's call.** Filing an issue cannot be undone. Report first and file what the user
  asks for. Anything that falls under `SECURITY.md` (unescaped output, a safe-mode bypass, a panic, a hang
  or super-linear time on small input) stays out of the public tracker unless the maintainer says
  otherwise: write it up privately and tell them. See `references/filing-issues.md`.
- **Sub-agent reports are leads.** They come back sounding certain. Re-run each repro yourself.
- **Say where you are.** A full audit runs for a long time. Give the user one line at each phase boundary;
  during the first audit they had to ask whether anything was still happening.

## Phase 0: set up the harness

Pick a work directory outside the repository (the session scratchpad if there is one) and run:

```bash
bash .claude/skills/readiness-audit/scripts/setup.sh <workdir>
```

It copies the audit scripts and seed probes into `<workdir>`, installs the Asciidoctor release the crate
tracks (`ASCIIDOCTOR_VERSION` in `parser/src/lib.rs`) if it is missing, builds `difftool` (the newest
published `asciidoc-html5` compiled against the parser source in this checkout), writes `audit.json` with
the versions and commit, and runs a one-probe smoke test. It needs network access to crates.io and
rubygems.org, and the release build takes a minute or two.

From here on, **work inside `<workdir>`**: the commands in the later phases are written to be run there,
and each script prints its usage with `--help`.

When the build fails, setup says which of three things happened:

- **The parser itself does not compile.** That is the first thing to tell the user, and `cargo test` does
  not catch it when the missing item still exists under `#[cfg(test)]` (this happened: two fixes that
  merged minutes apart left `main` unbuildable while every test passed). To audit meanwhile, add a
  `git worktree` of the last commit that builds, outside the repository, and re-run setup with
  `AUDIT_REPO_ROOT=<worktree>`; say in the report which commit was audited.
- **The converter does not compile against the parser** (errors inside `html5-src`): the parser's API
  moved on. Clone the converter's repository and re-run with `AUDIT_HTML5_SRC=<clone>`, or ask the user
  which converter revision to use. Do not fall back to the published parser: the audit would then test
  code that is not in this checkout.
- **`difftool/src` does not compile**: a parser API the tool calls was renamed. The tool is small, so fix
  the copy in the work directory and mention that the skill's copy needs the same change.

Note the commit and whether `audit.json` says `parser_dirty`. Findings are statements about that revision,
and on a busy repository the revision is stale within the hour: before reporting that something is still
broken, check that the fix is not simply newer than the commit you built.

## Phase 1: baseline and housekeeping

In a full audit, start the corpus run from Phase 2 in the background first; it needs no attention for
several minutes. These three run in the repository (the scan needs no harness: straight from the skill
folder it is `python3 .claude/skills/readiness-audit/scripts/scan_housekeeping.py --repo .`):

```bash
cargo test --workspace 2>&1 | grep 'test result'      # passed / failed / ignored, summed over the lines
cargo test --workspace -- --ignored 2>&1 | tail -40   # see "Ignored tests" below
python3 <workdir>/scan_housekeeping.py                 # candidates, by section
```

The scan prints candidates. Read the code around each one before it goes in the report; the scan cannot
tell these apart:

- **Markers.** A `TODO` or `FIXME` that the test suite quotes from upstream Ruby or AsciiDoc sources is not
  this crate's to-do. Look for "ported from", or for the marker sitting next to a quoted block.
- **Ignored tests.** For each `#[ignore]`, find the stated reason. An out-of-scope feature or a documented
  intentional divergence with an issue link is fine. One that waits on work nobody is tracking, or on work
  that can never happen in this crate (asserting HTML that only a converter produces), is a finding. Check
  whether the converter already does what the TODO describes. An ignored test that passes under
  `--ignored` is a stale ignore only if its body asserts something; a body that is just the `verifies!`
  quotation passes trivially.
- **Commented-out code.** The pattern is a heuristic; prose that happens to end in `;` matches it. Report
  real disabled code and debug prints, including in `sdd/`, which CI runs.
- **Hidden public items and suppressed lints.** Read the doc comment. An item that is `pub` only to satisfy
  a lint in a private module, or a macro kept on purpose with a note saying so, is not a defect. The
  first audit flagged one of each by mistake.
- **Stale phrases and version claims.** Most hits are ordinary prose. Check each claim against the code: a
  README that names an old version, a "not yet" for something that now exists, a "known gap until <date>"
  whose date has passed, a "filed but not yet fixed" for an issue that is closed, a module doc describing
  a convention the files no longer follow, an out-of-scope note for a feature that has since been
  implemented (which may mean tests under it can be promoted).

Also read, without the scan: the README's status paragraph, `ref/asciidoctor/README.md`, the module docs
at the top of `parser/src/tests/asciidoctor_rb/mod.rs`, and the doc comments on public items that admit a
gap (`grep -rnE '^\s*//[/!].*\b(currently|limitation|not supported|unsupported)\b' parser/src` finds most).

## Phase 2: the corpus run

```bash
bash run_corpus.sh        # run in the background; prints the tally at the end
```

It extracts the AsciiDoc inputs the repository already contains (language docs, the vendored Asciidoctor
test suite, this crate's own test inputs), converts each with both implementations, and writes
`difflist.tsv` and `classified.tsv`. The corpus is a large sample, not the whole of either suite: the
extractor takes heredocs and simple quoted inputs from the Ruby tests and the strings passed to
`.parse(...)` in the Rust tests, and leaves out inputs written in other forms (`extract_corpus.py --help`
lists them). Describe it that way in the report. For scale, at 0.33.0 the run had 4,314 inputs: 3,819 byte-identical,
244 differing only in whitespace, 250 really differing (167 of those tagged with an out-of-scope
feature), and one that Asciidoctor itself fails on. Numbers far from that shape mean the harness is
broken, not the crate.

Triage `classified.tsv`, the rows tagged `-` first:

```bash
python3 compare.py --ids 412,977    # source and unified diff for those inputs
python3 compare.py --grep 'colspan' --list
python3 minimize.py 412             # shrink to min/412.adoc while the two sides still disagree
```

Many rows share one cause, so group them by their first differing lines before reading any in depth.
A `PANIC` row means the crate panicked or hung, which is security-scope. Whitespace-only rows are nearly
always the converter's formatting; sample a few and move on. Skim the tagged rows at the end, because an
out-of-scope tag can hide an in-scope difference in the same input.

The run ends with a CRLF self-check: it converts a CRLF copy of the corpus with the crate and writes
`crlf_sensitive.tsv`, the inputs whose output changes with the line ending alone. Asciidoctor drops the
carriage return from every line before it parses, so each of those is a line-ending bug once a small
repro confirms it on both sides (`repro.py --crlf`). The corpus is all LF, which is why the first audit
missed this whole class until the check was added. Group the rows by cause and compare the causes with
the open CRLF issue, if there is one; the list is empty only when CRLF handling is sound.

## Phase 3: seed probes

`probes/` holds the probe sets kept from earlier audits, one file per area, and `probes/baseline.tsv`
records which of them differed at the revision named in its first line.

```bash
python3 seed_status.py
```

It runs every set and sorts the probes against the baseline:

- **fixed** (differed then, identical now). Report the count; it measures progress since the baseline.
- **regressed** (identical then, differs now). Look at each one. Either the crate broke something or the
  converter changed; attribute it as in Phase 5.
- **still differing.** Each of these should be accounted for: an open issue, an entry in
  `references/known-differences.md`, or it is a finding. `python3 known_issues.py` snapshots the tracker
  into `known_issues.tsv` (titles) and `tracker/` (the text of every issue). Titles are not enough,
  because minor differences sit inside batch issues whose title only names an area: `grep -l` the bodies
  for the construct or for a line of the probe. An open issue means known: count it and move on. A closed
  issue means the fix is incomplete, was undone, or is not in the commit you built: check the last one
  first, then report it and name the issue.

`python3 pairs.py --only '^LABEL' probes/blocks.txt` shows one probe's diff (`incpairs.py` for the
`.inc.txt` set, which holds multi-file include probes), and `repro.py --probe probes/blocks.txt LABEL`
shows both outputs in full.

`python3 seed_status.py --crlf` is the line-ending check for the seeds: it lists the probes that the
crate converts differently as a CRLF document than as an LF one (`seed_crlf.tsv`). `probes/crlf.txt`
holds the constructs known to be affected, so those show up while their issue is open; anything listed
from another set is the same kind of bug in a new place.

## Phase 4: new probes

Seeds only re-test what was found before. New findings come from new probes: small inputs written to
exercise one construct each, a few hundred per area. `references/probe-brief.md` lists the areas, the
kinds of input that found the most last time, and a brief to hand to sub-agents.

For a full audit, run the areas in parallel as sub-agents, one per area, each with that brief and the
current tracker snapshot. That costs a lot of tokens, so do it when the user asked for a thorough audit
or agreed to it; for a narrower request, probe the relevant area yourself.

Probe files use the format described in `pairs.py --help`. Spell trailing whitespace and invisible
characters with the visible forms (`␠`, `␉`, `⟦U+00A0⟧`), because editors strip the real ones and the
probe then tests nothing.

## Phase 5: verify, attribute, de-duplicate

For each candidate, before it reaches the report:

1. **Reproduce and shrink.** `python3 repro.py --tree --probe probes/x.txt LABEL`, or pipe source in. Cut
   the input down until removing anything else makes the difference go away.
2. **Attribute.** Is the tree wrong, or only the HTML? If the tree dump does not show the field in
   question, add a throwaway binary under `difftool/src/bin/` that prints it; guessing is how the
   misattributions happened.
3. **Rule out intent.** `grep -rn` the crate's tests and comments for the construct. A test named for the
   behavior, or a comment that says the crate differs on purpose, settles it. Check the README list and
   `references/known-differences.md`.
4. **Find out why Asciidoctor does it.** Its source is installed (`gem contents asciidoctor`). One sentence
   naming the file and method makes the issue fixable, and now and then it shows that Asciidoctor's own
   behavior is the bug, in which case the difference is not a finding.
5. **Locate the cause in the crate**, to a file and line if you can.
6. **Search the tracker**: `grep` the snapshot in `tracker/`, then the live search by the finding's
   distinctive terms (the command is in `known_issues.py --help`).
7. **Rank.** How likely is an ordinary document to hit it, and how bad is the result? Content lost or the
   rest of the document misparsed outranks wrong structure, which outranks wrong inline formatting, which
   outranks cosmetic differences.

## Phase 6: the report

Lead with the verdict, then the evidence. Use this order:

```
Verdict: ready or not, and the two or three things that decide it.
Baseline: revision audited; test counts; corpus tally; seed-probe tally (N of M now match).
To-do items
Commented-out code
Ignored tests
Divergences from Asciidoctor
  - a table of the ones to fix before release: one line each, what an author would see go wrong
  - the rest as counts by area, with batches of minor edge cases grouped
  - closed issues that still reproduce
Held back: anything under SECURITY.md, with where the private write-up is
Not reported as defects:
  - differences judged deliberate (and why), so the maintainer can overrule
  - converter-level findings, listed for the asciidoc-html5 tracker
```

State plainly what was not checked. If no issues were filed, end by offering to file them.

## Phase 7: filing, when asked

Read `references/filing-issues.md` first. In short: one issue per root cause, minor edge cases batched by
area, drafts built by `mkissue.py` from a spec so the pasted output is real, posted with
`file_issues.sh`, security-scope findings held back, and a public correction if an attribution turns out
wrong after filing.

## Auditing against a new Asciidoctor release

The release-watch workflow files a "Track Asciidoctor X.Y.Z for parity" issue when upstream moves ahead
of the release the crate tracks. The audit for that is the same harness pointed at the new release, with
one extra step that does not involve the crate at all:

```bash
AUDIT_ASCIIDOCTOR_VERSION=<new> bash .claude/skills/readiness-audit/scripts/setup.sh <workdir>
cd <workdir>
python3 asciidoctor_changes.py        # Asciidoctor <tracked> against Asciidoctor <new>
```

1. **What changed upstream.** `asciidoctor_changes.py` converts the corpus and the seed probes with both
   releases and writes `asciidoctor_changes.tsv`, one row per input whose HTML changed. Group the rows by
   cause and read them next to the release notes; a patch release typically changes a handful of inputs.
   Each cause is a behavior the crate has to follow, a fix that brings Asciidoctor to what the crate
   already does, or something out of scope. That list, not the release notes alone, is what the bump has
   to cover: the parser change, the crate's tests for the old behavior, and the vendored suite.
2. **Where the crate stands against the new release.** Run Phases 2 and 3 as usual; `audit.json` now names
   the new release, so every comparison is against it. In `seed_status.py`, **regressed** probes are the
   ones that matched the tracked release and do not match the new one. Cross-check them with step 1:
   a regressed probe that is not in `asciidoctor_changes.tsv` is a crate regression, not an upstream
   change.
3. **What the corpus cannot show.** The vendored suite under `ref/asciidoctor/` is still the old
   release's, so tests upstream added for new behavior are not in the corpus. If the session can fetch
   the new tag's `test/` directory, diff it against `ref/asciidoctor/test/` and turn the added cases into
   probes (Phase 4).
4. **Report** the upstream changes as a table (what changed, whether the crate already matches, what has
   to change), then the usual sections. Issues drafted with `mkissue.py` say which release they were
   tested against and which one the crate tracks.

After the bump lands, run the audit once more and re-record the seed baseline (see below), so the next
audit measures against the new release.

## Narrower requests

- **"Are the divergence issues fixed?"** Phases 0 and 3, then `python3 known_issues.py` and
  `python3 issue_repros.py --state closed --from <first issue number>`, which re-runs every repro in
  those issues and names the closed ones that still differ. It skips include repros (they need files on
  disk); check those through the include seed set.
- **"Any to-dos or ignored tests left?"** Phase 1 only; no harness needed.
- **"Check tables against Asciidoctor."** Phases 0, 3 for that file, and 4 for that area.
- **"Is this input a bug?"** Phase 0, then `repro.py --tree` and Phase 5.
- **"Asciidoctor X.Y.Z is out; what do we need to do?"** The section above.

## Keeping the skill current

These need a change to the repository, so propose them to the user; do not make them during an audit.

- Add newly confirmed repros to `probes/`, so the next audit re-tests them, and re-record the baseline
  whenever the probes change or an audit is finished: `python3 seed_status.py --write-baseline`, then
  copy `<workdir>/probes/baseline.tsv` over the skill's copy. Its first line names the revision and the
  Asciidoctor release it was recorded against.
- When the maintainer rules a difference deliberate, add it to `references/known-differences.md`; when a
  listed one changes, remove it.
- When the README's out-of-scope list changes, update `tags_for()` in `scripts/classify.py` and the list
  in `references/probe-brief.md`.
