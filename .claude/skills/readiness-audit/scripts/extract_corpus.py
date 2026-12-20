#!/usr/bin/env python3
"""Build the differential corpus: the AsciiDoc inputs the repository already
contains that can be picked out mechanically, de-duplicated, as
corpus/<set>/NNNNN.adoc plus corpus/manifest.txt (paths) and corpus/origin.txt
(where each input came from).

Sets:
    lang  pages, partials and examples of the vendored language documentation
    rb    heredoc inputs in the vendored Asciidoctor test suite
    rb1   single-line inputs in the same suite: a quoted string assigned to
          `input`, `str` or `para`
    rs    string literals passed to `.parse(...)` in this crate's own tests

This is a large sample, not the whole of either test suite. It leaves out Ruby
inputs written as %q(...) or %(...) literals, built by interpolation, or passed
straight to a helper such as block_from_string, and Rust inputs that do not go
through `.parse(...)` (a `Span::new(...)` handed to a block or inline parser).
`cargo test` exercises those; the differential run does not. Say so in a report
rather than calling the corpus complete, and cover a construct that matters
with a probe.

Usage: extract_corpus.py
"""
import ast, glob, hashlib, os, re, shutil
from collections import Counter

from auditlib import HERE, config, usage

usage(__doc__)
REPO = config()['repo']
OUT = os.path.join(HERE, 'corpus')
shutil.rmtree(OUT, ignore_errors=True)
os.makedirs(OUT)
seen = set()
manifest = []
origin = []

def add(setname, text, src):
    if not text.strip():
        return
    h = hashlib.sha1(text.encode('utf-8', 'surrogatepass')).hexdigest()
    if h in seen:
        return
    seen.add(h)
    d = os.path.join(OUT, setname)
    os.makedirs(d, exist_ok=True)
    p = os.path.join(d, f'{len(manifest):05d}.adoc')
    with open(p, 'w', encoding='utf-8') as f:
        f.write(text)
    manifest.append(p)
    origin.append(src)

# (a) language docs: pages, partials, examples
for p in sorted(glob.glob(f'{REPO}/ref/asciidoc-lang/docs/**/*.adoc', recursive=True)):
    add('lang', open(p, encoding='utf-8').read(), os.path.relpath(p, REPO))

# (b) Ruby test heredocs
heredoc = re.compile(r"<<~'?(\w+)'?[^\n]*\n(.*?)\n[ \t]*\1\b", re.S)
for p in sorted(glob.glob(f'{REPO}/ref/asciidoctor/test/*.rb')):
    src = open(p, encoding='utf-8').read()
    for m in heredoc.finditer(src):
        body = m.group(2)
        lines = body.split('\n')
        indents = [len(l) - len(l.lstrip(' ')) for l in lines if l.strip()]
        ind = min(indents) if indents else 0
        text = '\n'.join(l[ind:] if l.strip() else '' for l in lines) + '\n'
        ln = src.count('\n', 0, m.start()) + 1
        add('rb', text, f'{os.path.relpath(p, REPO)}:{ln}')
    # single-line: input = '...'
    for m in re.finditer(r"""(?:input|str|para)\s*=\s*(?:'((?:[^'\\]|\\.)*)'|"((?:[^"\\#]|\\.)*)")\s*$""", src, re.M):
        raw = m.group(1) if m.group(1) is not None else m.group(2)
        if m.group(1) is not None:
            text = raw.replace("\\'", "'").replace('\\\\', '\\')
        else:
            try:
                text = ast.literal_eval('"' + raw + '"')
            except Exception:
                continue
        ln = src.count('\n', 0, m.start()) + 1
        add('rb1', text + '\n', f'{os.path.relpath(p, REPO)}:{ln}')

# (c) Rust test inputs: .parse("...") and .parse(r#"..."#) and concat-with-backslash forms
def rust_unescape(s):
    out = []
    i = 0
    while i < len(s):
        c = s[i]
        if c == '\\':
            i += 1
            c = s[i]
            if c == 'n': out.append('\n')
            elif c == 't': out.append('\t')
            elif c == 'r': out.append('\r')
            elif c == '0': out.append('\0')
            elif c == '\\': out.append('\\')
            elif c == '"': out.append('"')
            elif c == "'": out.append("'")
            elif c == 'x':
                out.append(chr(int(s[i+1:i+3], 16))); i += 2
            elif c == 'u':
                j = s.index('}', i)
                out.append(chr(int(s[i+2:j], 16))); i = j
            elif c == '\n':
                # line continuation: skip following whitespace
                i += 1
                while i < len(s) and s[i] in ' \t\n\r':
                    i += 1
                continue
            else:
                out.append('\\' + c)
        else:
            out.append(c)
        i += 1
    return ''.join(out)

plain = re.compile(r'\.parse\(\s*"((?:[^"\\]|\\.)*)"\s*,?\s*\)', re.S)
raw = re.compile(r'\.parse\(\s*r(#*)"(.*?)"\1\s*,?\s*\)', re.S)
for p in sorted(glob.glob(f'{REPO}/parser/src/**/*.rs', recursive=True)):
    src = open(p, encoding='utf-8').read()
    for m in plain.finditer(src):
        try:
            text = rust_unescape(m.group(1))
        except Exception:
            continue
        if '\0' in text or any(0xD800 <= ord(ch) <= 0xDFFF for ch in text):
            continue
        ln = src.count('\n', 0, m.start()) + 1
        add('rs', text, f'{os.path.relpath(p, REPO)}:{ln}')
    for m in raw.finditer(src):
        ln = src.count('\n', 0, m.start()) + 1
        add('rs', m.group(2), f'{os.path.relpath(p, REPO)}:{ln}')

with open(os.path.join(OUT, 'manifest.txt'), 'w') as f:
    f.write('\n'.join(manifest) + '\n')
with open(os.path.join(OUT, 'origin.txt'), 'w') as f:
    f.write('\n'.join(origin) + '\n')
print(Counter(os.path.basename(os.path.dirname(m)) for m in manifest))
