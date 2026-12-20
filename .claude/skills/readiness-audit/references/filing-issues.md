# Filing the findings

Read this before creating any issue. Filing publishes to a public tracker and cannot be taken back, so it
happens when the user asks for it, for the findings they asked about.

## Contents

1. What goes where
2. Findings under the security policy
3. Grouping
4. Writing a divergence issue
5. Housekeeping issues
6. Posting
7. After filing

## 1. What goes where

| Finding | Destination |
| --- | --- |
| Parser-level divergence, unintentional, not yet filed | An issue in this repository |
| Parser-level divergence already filed and open | Nothing. Count it in the report |
| Divergence whose issue is closed but which still reproduces | First check that the commit that closed it is in the revision you built. If it is, tell the user. A new issue that links the old one is usually right; a comment on a closed issue is easy to miss |
| Converter-level difference | The asciidoc-html5 tracker if the session can reach it and the user asks; otherwise a list in the report |
| Deliberate difference | The report only, so the maintainer can overrule |
| Anything `SECURITY.md` covers | Not the public tracker. See below |
| To-do, ignored-test, commented-out-code and stale-doc findings | Issues only if the user asks; they asked separately last time |

A request to "file the divergences" covers the first row. It does not cover housekeeping findings or
security-scope findings; ask about those.

## 2. Findings under the security policy

`SECURITY.md` asks that vulnerabilities not be reported through public issues, and defines them: markup
that reaches the HTML unescaped outside the by-design mechanisms, a way around the rejection of dangerous
link schemes, a safe-mode bypass, and a panic, abort, hang or super-linear time or memory on a small
input. Read the file itself; the definition may have changed. Behavior that matches Asciidoctor in the
same safe mode, and raw HTML through passthroughs or attribute references, are excluded there.

When a finding fits:

1. Do not put it, or a description that gives it away, in any public issue or comment.
2. Write it up in the work directory: summary, tested version and safe mode, minimal input and both
   outputs, which forms are affected and which are not, where in the code, impact stated without
   inflating it, and how it was found. `SECURITY.md` lists what the maintainer wants in a report.
3. Tell the user that it was held back and why, with the file's full path. Give the fields for a
   private advisory: title, ecosystem `Rust`, package `asciidoc-parser`, affected versions, severity,
   CWE.
4. Try the private channel only if the user asks for it to be filed:
   `gh api -X POST repos/OWNER/NAME/security-advisories --input advisory.json` creates a draft advisory
   for a repository admin; `.../security-advisories/reports` is the reporter's form. Cloud sessions often
   cannot write to either path. If both are refused, say so and leave it with the user; do not look for
   another route.
5. If the maintainer then says to file it publicly, that is their decision about their own policy. Do it,
   and say in the issue that it was filed publicly at the maintainer's request.

## 3. Grouping

One issue per root cause. Two inputs that fail for the same reason are one issue with two repros; one
input that shows two unrelated problems is two issues.

Minor edge cases, the kind no ordinary document hits, go into one batch issue per area ("Lists and tables:
minor differences from Asciidoctor"), as a numbered list with a repro for each and a notes section. A
batch keeps the tracker readable; forty single-line issues do not.

Order the filing by impact, so the issue numbers roughly follow priority.

## 4. Writing a divergence issue

Build the draft with `mkissue.py` from a spec file (`mkissue.py --help` shows the spec format). It runs
each repro through both implementations and pastes the real outputs, and it stops if a repro no longer
differs. Hand-edited output in an issue is how stale claims get filed.

- **Title**: what an author would observe, in the document's terms. "A `////` comment block before the
  document title stops the header from being parsed", not "header.rs mishandles comments".
- **Summary**: one paragraph. What is written, what should happen, what happens instead. Cite the
  language documentation when it describes the behavior.
- **Repros**: minimal. Add a second one only when it shows a different face of the same cause, and a tree
  dump (`'tree': True`) when it is what proves the parser is responsible.
- **Cause**: what Asciidoctor does (file and method) and where the crate differs (path and line). If you
  did not trace it, say that and give the nearest thing you know; do not guess at a line.
- **Impact** (optional): who hits it. **Notes** (optional): related cases, what is deliberate nearby,
  what you did not check.

If the session has to sign what it posts, put the signature in `issue_footer.md` in the work directory;
`mkissue.py` appends it to every draft.

Keep each repro in a fenced `asciidoc` block, as `mkissue.py` writes it. `issue_repros.py` re-runs those
blocks in a later audit to see whether the issue is really fixed, and it reads the notes `mkissue.py`
puts under a block (CRLF line endings, safe mode, control).

Before posting each draft, search the tracker once more by its distinctive terms, and read the draft as
the maintainer would: is every claim in it something you ran or read?

## 5. Housekeeping issues

These are not differential, so write `issues/<key>.title` and `issues/<key>.md` by hand. Group by the kind
of cleanup, which is how they will be fixed: ignored tests together, leftover debug output and
commented-out code together, stale prose together, and a separate issue for each real gap in the public
API. Give `path:line` for every item, quote the stale text, and say what is true now.

## 6. Posting

```bash
bash <workdir>/file_issues.sh <key> [<key> ...]
```

It posts with `gh api` (REST), which works in cloud sessions where `gh issue create` does not, records
each URL in `issues/filed.tsv`, and skips keys already filed, so it can be re-run after a failure. Tell
the user the count and link the important ones; link the tracker for the rest.

## 7. After filing

If later work shows an issue was wrong (most often: it was the converter, not the parser), it needs a
correction on the issue itself: a short comment that names the item, what the tree actually shows, and
what still stands. A wrong issue left uncorrected costs whoever picks it up more than the correction
costs you. Commenting is publishing too, so tell the user what needs correcting and post it once they
agree, or straight away if they asked you to keep the filed issues accurate.
