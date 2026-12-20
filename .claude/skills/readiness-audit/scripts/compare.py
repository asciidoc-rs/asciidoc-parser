#!/usr/bin/env python3
"""Compare the two batch outputs of the corpus run (out_rb = Asciidoctor,
out_rs = crate). Prints the tally to stderr, then:

    compare.py --list                 one line per differing input: id, kind, origin, first differing lines
    compare.py --show 20              the first 20 differences in full (source + unified diff)
    compare.py --ids 12,340           those inputs in full
    compare.py --grep 'REGEX' --list  only differences whose diff matches
    compare.py --set rb --list        only one corpus set (lang, rb, rb1, rs)

Kinds: `diff` real difference, `ws` whitespace-only difference, `PANIC` the crate
panicked or hung on the input (a finding in its own right; see the skill).
"""
import difflib, os, re, sys, collections, argparse

ap = argparse.ArgumentParser()
ap.add_argument('--rs', default='out_rs')
ap.add_argument('--rb', default='out_rb')
ap.add_argument('--corpus', default='corpus')
ap.add_argument('--show', type=int, default=0)
ap.add_argument('--set', default=None)
ap.add_argument('--grep', default=None, help='regex over the unified diff')
ap.add_argument('--ids', default=None, help='comma-separated ids to show in full')
ap.add_argument('--list', action='store_true')
ap.add_argument('--maxsrc', type=int, default=1200)
args = ap.parse_args()
from auditlib import HERE
os.chdir(HERE)
manifest = open(f'{args.corpus}/manifest.txt').read().split('\n')
origin = open(f'{args.corpus}/origin.txt').read().split('\n')

def norm_ws(s):
    return re.sub(r'\s+', ' ', s).strip()

def norm(s):
    # tolerate trailing newline difference only
    return s.rstrip('\n')

stats = collections.Counter()
diffs = []
for i, path in enumerate(manifest):
    if not path:
        continue
    setname = os.path.basename(os.path.dirname(path))
    if args.set and setname != args.set:
        continue
    try:
        a = open(f'{args.rb}/{i}.html', encoding='utf-8', errors='replace').read()
    except FileNotFoundError:
        stats['rb-missing'] += 1; continue
    try:
        b = open(f'{args.rs}/{i}.html', encoding='utf-8', errors='replace').read()
    except FileNotFoundError:
        stats['rs-missing'] += 1; continue
    if a.startswith('EXCEPTION'):
        stats['rb-exception'] += 1; continue
    if b.startswith('PANIC'):
        stats['rs-PANIC'] += 1; diffs.append((i, 'PANIC', a, b)); continue
    if norm(a) == norm(b):
        stats['same'] += 1; continue
    if norm_ws(a) == norm_ws(b):
        stats['ws-only'] += 1; diffs.append((i, 'ws', a, b)); continue
    stats['diff'] += 1
    diffs.append((i, 'diff', a, b))

print(dict(stats), file=sys.stderr)

def udiff(a, b):
    return '\n'.join(difflib.unified_diff(a.split('\n'), b.split('\n'), 'asciidoctor', 'crate', lineterm='', n=1))

ids = set(int(x) for x in args.ids.split(',')) if args.ids else None
shown = 0
for i, kind, a, b in diffs:
    if ids is not None and i not in ids:
        continue
    d = udiff(a, b)
    if args.grep and not re.search(args.grep, d):
        continue
    if args.list:
        first = [l for l in d.split('\n') if l[:1] in '+-' and not l.startswith(('+++', '---'))][:2]
        print(f'{i}\t{kind}\t{origin[i]}\t{" || ".join(x[:110] for x in first)}')
        continue
    if ids is None and shown >= args.show:
        break
    shown += 1
    src = open(manifest[i], encoding='utf-8').read()
    print('=' * 100)
    print(f'#{i} [{kind}] {origin[i]}')
    print('--- source ---')
    print(src[:args.maxsrc] + ('…' if len(src) > args.maxsrc else ''))
    print('--- diff (-asciidoctor +crate) ---')
    print(d[:6000])
