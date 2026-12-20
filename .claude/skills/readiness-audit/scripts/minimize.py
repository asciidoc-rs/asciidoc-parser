#!/usr/bin/env python3
"""Line-based delta debugging: shrink a corpus input while Asciidoctor and the
crate still disagree on it, without wandering into an out-of-scope feature.

Usage: minimize.py <id> [<id> ...]      ids index corpus/manifest.txt; writes min/<id>.adoc

The result is a starting point for a hand-written minimal repro, not the repro
itself: delta debugging keeps *a* difference, which is not always the one the
full input showed. Check the shrunk input with repro.py before relying on it.
"""
import os, re, sys

from auditlib import HERE, Asciidoctor, crate, usage

usage(__doc__, need_args=True)
os.chdir(HERE)
manifest = open('corpus/manifest.txt').read().split('\n')
os.makedirs('min', exist_ok=True)
_rb = Asciidoctor()

def rb_html(src):
    return _rb.html(src)

def rs_html(src):
    return crate(src)

def norm(h):
    return '\n'.join(l for l in h.split('\n') if l.strip())

OOS = re.compile(r'\{set:|^:doctype:|^:compat-mode|\[partintro\]', re.M)
def setext(lines):
    for a, b in zip(lines, lines[1:]):
        if a.strip() and re.fullmatch(r'(=+|-+|~+|\^+|\++)\s*', b) and len(b.strip()) >= 2 and abs(len(b.rstrip()) - len(a.rstrip())) <= 2:
            return True
    return False

def differs(lines):
    src = '\n'.join(lines) + '\n'
    if OOS.search(src) or setext(lines):
        return False
    if len(re.findall(r'^= \S', src, re.M)) > 1:
        return False
    a = rb_html(src)
    if a.startswith('EXCEPTION'):
        return False
    return norm(a) != norm(rs_html(src))

def ddmin(lines):
    n = 2
    while len(lines) >= 2:
        chunk = max(1, len(lines) // n)
        reduced = False
        for i in range(0, len(lines), chunk):
            cand = lines[:i] + lines[i + chunk:]
            if cand and differs(cand):
                lines = cand; n = max(n - 1, 2); reduced = True; break
        if not reduced:
            if chunk == 1:
                break
            n = min(len(lines), n * 2)
    return lines

for sid in sys.argv[1:]:
    i = int(sid)
    lines = open(manifest[i], encoding='utf-8').read().rstrip('\n').split('\n')
    if not differs(lines):
        print(f'{i}: no in-scope difference'); continue
    m = ddmin(lines)
    open(f'min/{i}.adoc', 'w').write('\n'.join(m) + '\n')
    print(f'{i}: {len(lines)} -> {len(m)} lines', flush=True)
