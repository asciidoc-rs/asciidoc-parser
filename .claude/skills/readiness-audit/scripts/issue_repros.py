#!/usr/bin/env python3
"""Re-run the repros in filed issues through both implementations.

Usage:
    issue_repros.py 1643 1645 ...             the issues named
    issue_repros.py --state closed --from 1627    every closed issue numbered 1627 or above
    issue_repros.py -v ...                    also print each block's source

Run known_issues.py first: this reads the issue text from tracker/.

Every fenced `asciidoc` block in an issue is taken as one repro and gets one line:

    same   the two implementations now agree on it
    DIFF   they still disagree
    skip   it uses include::, which needs files on disk (re-create those by hand
           with incpairs.py, or check the matching probes in probes/includes.inc.txt)

Read the result against the issue's state. A closed issue should be all `same`;
a `DIFF` there means the fix is incomplete or was undone, unless the block is an
example of syntax and not a repro, which only reading the issue can tell you.
A block the issue marks as a control is expected to be `same` either way.

Blocks are decoded the way probe files are (␠, ␉, ⟦U+XXXX⟧). An issue from the
first audit that spells a tab as → says so in its text ("`→` is a tab"); only in
such an issue is the arrow read as a tab, and the line says so. Anywhere else an
arrow is ordinary text. The notes mkissue.py writes under a block are honored:
no final newline, CRLF line endings, the safe mode or --standalone, and controls.
"""
import argparse
import glob
import os
import re

from auditlib import HERE, Asciidoctor, body_only, crate, decode, norm, to_crlf

ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
ap.add_argument('numbers', nargs='*', type=int)
ap.add_argument('--state', choices=('open', 'closed', 'all'))
ap.add_argument('--from', dest='first', type=int, default=0)
ap.add_argument('-v', action='store_true')
args = ap.parse_args()
os.chdir(HERE)
if not os.path.isdir('tracker'):
    raise SystemExit('tracker/ not found: run known_issues.py first')
if not args.numbers and not args.state:
    ap.error('name some issues, or give --state')

# group 1: the fence (three or more backticks; the block ends at the same run),
# group 2: the source, group 3: the parenthesized notes that follow the block.
BLOCK = re.compile(r'^(`{3,})asciidoc[ \t]*\n(.*?)\n\1[ \t]*\n((?:[ \t]*\n|\([^\n]*\)[ \t]*\n)*)', re.S | re.M)
ARROW_IS_TAB = re.compile(r'→`?\s+(?:is|marks|means|stands for)\s+a\s+tab')
rb = Asciidoctor()
counts = {'same': 0, 'DIFF': 0, 'skip': 0}
reopen = []
paths = sorted(glob.glob('tracker/*.md'), key=lambda p: int(os.path.basename(p)[:-3]))
for path in paths:
    number = int(os.path.basename(path)[:-3])
    text = open(path, encoding='utf-8').read()
    head, _, body = text.partition('\n')
    m = re.match(r'<!-- #\d+ \| (\w+) \| (\S+) \| (.*) -->$', head)
    state, title = (m.group(1), m.group(3)) if m else ('?', '')
    if args.numbers:
        if number not in args.numbers:
            continue
    elif number < args.first or (args.state != 'all' and state != args.state):
        continue
    blocks = [(m.group(2), m.group(3)) for m in BLOCK.finditer(body + '\n')]
    arrow_tabs = bool(ARROW_IS_TAB.search(body))
    if not blocks:
        if args.numbers:
            print(f'#{number} [{state}] {title[:80]}\n   no asciidoc blocks')
        continue
    print(f'#{number} [{state}] {title[:80]}')
    for i, (shown, notes) in enumerate(blocks, 1):
        remarks = []
        if 'include::' in shown:
            verdict = 'skip'
            remarks.append('needs files on disk')
        else:
            src = decode(shown) + ('' if '(no final newline)' in notes else '\n')
            if arrow_tabs and '→' in src:
                src = src.replace('→', '\t')
                remarks.append('→ read as a tab')
            flags = []
            mode = re.search(r'both sides run with `([^`]*)`', notes)
            if mode:
                flags = mode.group(1).split()
                remarks.append(' '.join(flags))
            if 'CRLF line endings' in notes:
                src = to_crlf(src)
                remarks.append('CRLF')
            if '(control' in notes:
                remarks.append('control')
            standalone = '--standalone' in flags
            safe = next((f[2:] for f in flags if f in ('--unsafe', '--safe', '--server')), 'secure')
            a, b = rb.html(src, safe, standalone), crate(src, *flags)
            if standalone:
                a, b = body_only(a), body_only(b)
            verdict = 'same' if norm(a) == norm(b) else 'DIFF'
            if verdict == 'DIFF' and state == 'closed' and number not in reopen:
                reopen.append(number)
        counts[verdict] += 1
        first = next((line for line in shown.split('\n') if line.strip()), '')
        print(f"   {i}: {verdict}  {first[:60]!r}" + (f"   [{'; '.join(remarks)}]" if remarks else ''))
        if args.v:
            print('      | ' + shown.replace('\n', '\n      | '))
print(f"-- {counts['same']} same, {counts['DIFF']} DIFF, {counts['skip']} skipped")
if reopen:
    print('closed issues with a block that still differs: ' + ', '.join(f'#{n}' for n in reopen))
