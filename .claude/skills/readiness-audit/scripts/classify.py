#!/usr/bin/env python3
"""Tag each differing corpus input with the documented out-of-scope features its
source uses, so that triage can start with the untagged ones.

Reads difflist.tsv (from `compare.py --list`), writes classified.tsv with the
columns: id, kind, origin, tags, first differing lines. A tag of `-` means no
out-of-scope feature was spotted. The tags are heuristics for the features the
README lists under "No planned support"; when that list changes, change
tags_for() to match. A tagged input can still hide an in-scope difference, so
skim the tagged ones too once the untagged ones are done.
"""
import re, sys, os
from auditlib import HERE, usage
usage(__doc__)
os.chdir(HERE)
manifest = open('corpus/manifest.txt').read().split('\n')
rows = [l.rstrip('\n').split('\t') for l in open('difflist.tsv')]

def tags_for(src, kind, first):
    t = []
    lines = src.split('\n')
    # setext: text line followed by underline of =,-,~,^,+ with similar length
    for a, b in zip(lines, lines[1:]):
        if a.strip() and not a.startswith(('=', '.', '[', '|', '-', '*', '/')) and re.fullmatch(r'(=+|-+|~+|\^+|\++)', b) and len(b) >= 2 and abs(len(b) - len(a)) <= 2 and not re.fullmatch(r'(-{4,}|={4,}|\+{4,})', b) :
            t.append('setext'); break
        if a.strip() and re.fullmatch(r'(={2,}|-{2,}|~{2,}|\^{2,}|\+{2,})', b) and abs(len(b) - len(a)) <= 2 and not a.startswith(('[', '.', '|', '//')) and not re.fullmatch(r'[-=+~^_*./]+', a):
            t.append('setext'); break
    if '{set:' in src: t.append('set:')
    if re.search(r'^:doctype:\s*(book|manpage)', src, re.M) or '[partintro]' in src or re.search(r'^\[(part|preface|colophon|dedication)', src, re.M):
        t.append('book/manpage')
    if len(re.findall(r'^= \S', src, re.M)) > 1 or (re.search(r'^= \S', src, re.M) and not re.match(r'(\s*(//[^\n]*|:[^\n]*|\[[^\n]*\])?\n)*= \S', src)):
        t.append('level0-in-body')
    if re.search(r'^:compat-mode', src, re.M): t.append('compat')
    if re.search(r'^include::', src, re.M): t.append('include')
    return t

out = []
for r in rows:
    i = int(r[0]); kind = r[1]
    src = open(manifest[i], encoding='utf-8').read()
    t = tags_for(src, kind, r[3] if len(r) > 3 else '')
    out.append((i, kind, r[2], ','.join(t) or '-', r[3] if len(r) > 3 else ''))
import collections
c = collections.Counter((k, t) for _, k, _, t, _ in out)
for (k, t), n in sorted(c.items(), key=lambda x: -x[1]):
    print(f'{n:5d} {k:5s} {t}', file=sys.stderr)
with open('classified.tsv', 'w') as f:
    for row in out:
        f.write('\t'.join(map(str, row)) + '\n')
