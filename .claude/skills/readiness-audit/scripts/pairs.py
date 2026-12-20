#!/usr/bin/env python3
"""Run a file of small probes through Asciidoctor and the crate; print the ones that differ.

Usage: pairs.py [options] <probes-file>

  -v              also list the probes whose output is identical
  --unsafe | --safe | --server   safe mode for both sides (default: secure)
  --standalone    compare standalone documents (the <body> only, minus the timestamp)
  --crlf          convert every probe to CRLF line endings before running it
  --crlf-self     do not run Asciidoctor; compare the crate's output for the LF
                  form of each probe (shown as -) with its output for the CRLF
                  form (+). Asciidoctor drops the carriage return from every
                  line, so a probe that differs here is a line-ending bug
  --tree          for each differing probe, also print the parser's block tree
  --only REGEX    run only the probes whose label matches (a regex search, so
                  `F1` also selects F10; anchor it, `^F1 `, for one probe)

Probe file format: each probe starts with a line `@@@ <label>`; the lines up to
the next `@@@` are its AsciiDoc source. ␠ stands for a space, ␉ for a tab and
⟦U+XXXX⟧ for that code point, so trailing whitespace and control characters stay
visible and survive editors. Every probe ends with exactly one newline: end the
last line with <<NONL>> for a source with no final newline, and spell extra
trailing newlines as ⟦U+000A⟧.

Blank lines in the HTML are ignored. The exit status is 0 either way; read the
last line (`-- N/M identical`) for the tally.
"""
import argparse
import difflib
import re

from auditlib import Asciidoctor, body_only, crate, decode, mask_clock, norm, read_probes, to_crlf, to_lf

ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
ap.add_argument('probes')
ap.add_argument('-v', action='store_true')
ap.add_argument('--unsafe', action='store_true')
ap.add_argument('--safe', action='store_true')
ap.add_argument('--server', action='store_true')
ap.add_argument('--standalone', action='store_true')
ap.add_argument('--crlf', action='store_true')
ap.add_argument('--crlf-self', action='store_true')
ap.add_argument('--tree', action='store_true')
ap.add_argument('--only')
args = ap.parse_args()

safe = 'unsafe' if args.unsafe else 'safe' if args.safe else 'server' if args.server else 'secure'
flags = ([f'--{safe}'] if safe != 'secure' else []) + (['--standalone'] if args.standalone else [])
rb = None if args.crlf_self else Asciidoctor()
names = ('crate, LF', 'crate, CRLF') if args.crlf_self else ('asciidoctor', 'crate')
same = total = 0
for label, shown in read_probes(args.probes):
    if args.only and not re.search(args.only, label):
        continue
    total += 1
    src = decode(shown)
    if args.crlf_self:
        src = to_crlf(src)
        a, b = mask_clock(crate(to_lf(src), *flags)), mask_clock(crate(src, *flags))
    else:
        if args.crlf:
            src = to_crlf(src)
        a, b = rb.html(src, safe, args.standalone), crate(src, *flags)
    if args.standalone:
        a, b = body_only(a), body_only(b)
    a, b = norm(a), norm(b)
    if a == b:
        same += 1
        if args.v:
            print(f'  same  {label}')
        continue
    print(f'DIFF  {label}')
    print('   | ' + shown.rstrip('\n').replace('\n', '\n   | '))
    for line in difflib.unified_diff(a.split('\n'), b.split('\n'), *names, lineterm='', n=0):
        if not line.startswith(('---', '+++', '@@')):
            print('      ' + line[:260])
    if args.tree:
        print('      tree:')
        print('      ' + crate(src, '--tree', *flags[:1] if safe != 'secure' else []).rstrip('\n').replace('\n', '\n      '))
print(f'-- {same}/{total} identical')
