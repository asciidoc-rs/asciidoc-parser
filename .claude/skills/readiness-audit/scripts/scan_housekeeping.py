#!/usr/bin/env python3
"""List the housekeeping candidates in the repository: to-do markers, ignored
tests, leftover debug output, commented-out code, and prose that describes a
state the project may have moved past.

Usage: scan_housekeeping.py [--repo DIR] [--section NAME ...]

Every line printed is a *candidate*, not a finding. Read the code around each
one before reporting it: a marker inside a quoted upstream test, an item that is
`pub` only to satisfy a lint, or an `#[ignore]` with a stated reason is not a
defect. String-literal contents are blanked before the Rust scans, which removes
the vendored Ruby and AsciiDoc text that the spec tests quote verbatim.

Sections: todo-macros, markers, ignored-tests, debug-output, commented-out-code,
suppressed-lints, hidden-public-items, stale-phrases, version-claims.
"""
import argparse
import os
import re
import subprocess
import sys

ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
ap.add_argument('--repo')
ap.add_argument('--section', action='append')
args = ap.parse_args()

if args.repo:
    REPO = args.repo
else:
    try:
        from auditlib import config
        REPO = config()['repo']
    except (ImportError, SystemExit):
        REPO = subprocess.check_output(['git', 'rev-parse', '--show-toplevel'], text=True).strip()
os.chdir(REPO)

# Vendored upstream material and this skill's own files are not the crate's code.
SKIP = ('ref/', '.claude/', 'target/')
tracked = [f for f in subprocess.check_output(['git', 'ls-files'], text=True).split('\n')
           if f and not f.startswith(SKIP)]
rust = [f for f in tracked if f.endswith('.rs')]
prose = [f for f in tracked if f.endswith(('.md', '.adoc', '.toml', '.yml', '.yaml'))
         and os.path.basename(f) != 'CHANGELOG.md']


def strip_strings(src):
    """Blank out string and char literal contents, keeping line structure, so the
    scans see only code and comments."""
    out, i, n = [], 0, len(src)
    while i < n:
        c = src[i]
        if src.startswith('//', i):
            j = src.find('\n', i)
            j = n if j == -1 else j
            out.append(src[i:j]); i = j; continue
        if src.startswith('/*', i):
            depth, j = 1, i + 2
            while j < n and depth:
                if src.startswith('/*', j): depth += 1; j += 2
                elif src.startswith('*/', j): depth -= 1; j += 2
                else: j += 1
            out.append(src[i:j]); i = j; continue
        m = re.match(r'b?r(#*)"', src[i:i + 40])
        if m and (i == 0 or not (src[i - 1].isalnum() or src[i - 1] == '_')):
            end = '"' + m.group(1)
            j = src.find(end, i + len(m.group(0)))
            j = n if j == -1 else j
            out.append(re.sub(r'[^\n]', ' ', src[i:j + len(end)])); i = j + len(end); continue
        if c == '"':
            j = i + 1
            while j < n and src[j] != '"':
                if src[j] == '\\': j += 1
                j += 1
            out.append(re.sub(r'[^\n]', ' ', src[i:j + 1])); i = j + 1; continue
        if c == "'":
            m2 = re.match(r"'(?:\\.[^']*|[^'\\])'", src[i:i + 12])
            if m2:
                out.append(' ' * len(m2.group(0))); i += len(m2.group(0)); continue
        out.append(c); i += 1
    return ''.join(out)


CODE_LIKE = re.compile(
    r'''^\s*//(?![/!])\s*(?:
        (?:pub(?:\([a-z]+\))?\s+)?(?:fn|struct|enum|impl|trait|mod|use|const|static|type)\s+\w
      | let\s+(?:mut\s+)?\w+.*=
      | (?:if|while|for|match)\s+.*\{\s*$
      | \}\s*(?:else\s*\{)?\s*$
      | \#\[\w+
      | (?:assert|assert_eq|assert_ne|debug_assert|println|eprintln|dbg|panic|todo|unimplemented|vec|format|write|writeln)!\s*[\(\[]
      | [\w:\.\(\)&\*<>\[\], ]+\s*=\s*[^=].*;\s*$
      | [\w:\.]+\(.*\)\s*;\s*$
      | [\w:\.]+\(.*\)\?\s*;\s*$
      | return\b.*;\s*$
      | \.\w+\(.*\)\s*[;,]?\s*$
    )''', re.X)

# Phrases that describe a state the project may have moved past. Deliberately
# narrow: "placeholder", "temporary" and "experimental" are ordinary vocabulary in
# this code base (passthrough placeholders, Rust temporaries, the `experimental`
# attribute) and would drown the real hits.
STALE = re.compile(
    r'\b(not yet|for now|temporarily|temporary (?:parser|hack|fix|workaround|measure|solution)|'
    r'in progress|WIP\b|known gap|to be (?:implemented|done|decided)|'
    r'will be (?:implemented|migrated|added|removed)|planned\b|unimplemented|someday|stubbed|'
    r'as of version|one file at a time)|\b(?-i:EXPERIMENT)\b', re.I)

sections = {name: [] for name in (
    'todo-macros', 'markers', 'ignored-tests', 'debug-output', 'commented-out-code',
    'suppressed-lints', 'hidden-public-items', 'stale-phrases', 'version-claims')}


def add(section, path, lineno, text):
    sections[section].append(f'{path}:{lineno}: {text.strip()[:170]}')


for path in rust:
    try:
        src = open(path, encoding='utf-8').read()
    except (OSError, UnicodeDecodeError):
        continue
    lines = strip_strings(src).split('\n')
    for n, line in enumerate(lines, 1):
        code = line.split('//', 1)[0]
        comment = line[len(code):]
        if re.search(r'\b(todo|unimplemented)!\s*\(', code):
            add('todo-macros', path, n, line)
        if re.search(r'\b(TODO|FIXME|XXX|HACK)\b', comment):
            add('markers', path, n, line)
        if re.search(r'#\[ignore', code):
            name = next((m.group(1) for later in lines[n - 1:n + 40]
                         if (m := re.search(r'\bfn\s+(\w+)', later.split('//', 1)[0]))), '?')
            reason = ' '.join(l.strip().lstrip('/ ') for l in lines[max(0, n - 4):n - 1] if l.strip().startswith('//'))
            reason += ' ' + ' '.join(l.strip().lstrip('/ ') for l in lines[n:n + 3] if l.strip().startswith('//'))
            add('ignored-tests', path, n, f'{name}  -- comment: {reason.strip()[:110] or "(none)"}')
        if re.search(r'\bdbg!\s*\(', code):
            add('debug-output', path, n, line)
        if CODE_LIKE.match(line):
            add('commented-out-code', path, n, line)
        if re.search(r'#!?\[allow\((dead_code|unused|unreachable)', code):
            add('suppressed-lints', path, n, line)
        if re.search(r'#\[doc\(hidden\)\]', code):
            item = next((later.strip() for later in lines[n:n + 4] if later.strip().startswith('pub')), '')
            if item:
                add('hidden-public-items', path, n, item)
        if STALE.search(comment):
            add('stale-phrases', path, n, comment)

version = ''
try:
    version = re.search(r'^version\s*=\s*"([^"]+)"', open('parser/Cargo.toml', encoding='utf-8').read(), re.M).group(1)
except (OSError, AttributeError):
    pass
for path in prose:
    try:
        text = open(path, encoding='utf-8').read()
    except (OSError, UnicodeDecodeError):
        continue
    for n, line in enumerate(text.split('\n'), 1):
        if path.endswith('.md') and STALE.search(line):
            add('stale-phrases', path, n, line)
        if path.endswith('.md'):
            for m in re.finditer(r'\b(?:version|v)\s*(\d+\.\d+\.\d+)\b', line, re.I):
                if m.group(1) != version and 'asciidoctor' not in line.lower():
                    add('version-claims', path, n, f'[crate is at {version}] {line}')
                    break

wanted = args.section or list(sections)
for name in wanted:
    if name not in sections:
        sys.exit(f'unknown section {name!r}; choose from {", ".join(sections)}')
    hits = sections[name]
    print(f'== {name} ({len(hits)})')
    for hit in hits:
        print('  ' + hit)
    print()
