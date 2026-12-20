#!/usr/bin/env python3
"""Show one input through both implementations: Asciidoctor's HTML, the crate's
HTML and, with --tree, the parser's own block tree.

Usage:
    repro.py [--tree] [--standalone] [--crlf] [--unsafe|--safe|--server] < source.adoc
    repro.py [...] -f FILE
    repro.py [...] --probe PROBES-FILE LABEL      (one probe out of a pairs.py file)

Input given on stdin or with -f is used byte for byte; add --decode to apply the
probe-file spellings (␠, ␉, ⟦U+XXXX⟧) to it as well. --crlf converts the input
to CRLF line endings first. --probe takes the probe's whole label or its first
word (pairs.py --only, by contrast, takes a regex).

The last line is the verdict, `== same` or `== DIFF`, by the comparison pairs.py
makes (blank lines ignored).

The tree is how a difference gets attributed. If the tree already holds what
Asciidoctor's document model would hold and only the HTML differs, the
difference belongs to the converter (asciidoc-html5), not to the parser.
"""
import argparse
import sys

from auditlib import Asciidoctor, body_only, crate, decode, norm, read_probes, to_crlf

ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
ap.add_argument('--tree', action='store_true')
ap.add_argument('--standalone', action='store_true')
ap.add_argument('--unsafe', action='store_true')
ap.add_argument('--safe', action='store_true')
ap.add_argument('--server', action='store_true')
ap.add_argument('--decode', action='store_true')
ap.add_argument('--crlf', action='store_true')
ap.add_argument('-f', dest='file')
ap.add_argument('--probe', nargs=2, metavar=('FILE', 'LABEL'))
args = ap.parse_args()

if args.probe:
    probes, want = read_probes(args.probe[0]), args.probe[1]
    matches = [s for label, s in probes if label == want] or [s for label, s in probes if label.split()[0] == want]
    if len(matches) != 1:
        near = [label for label, _ in probes if want in label][:12]
        sys.exit(f'{"no" if not matches else "more than one"} probe labelled {want!r} in {args.probe[0]}'
                 + (': ' + '; '.join(near) if near else ''))
    src = decode(matches[0])
elif args.file:
    src = open(args.file, encoding='utf-8', newline='').read()
else:
    src = sys.stdin.read()
if args.decode:
    src = decode(src)
if args.crlf:
    src = to_crlf(src)

safe = 'unsafe' if args.unsafe else 'safe' if args.safe else 'server' if args.server else 'secure'
mode = [f'--{safe}'] if safe != 'secure' else []
a = Asciidoctor().html(src, safe, args.standalone)
b = crate(src, *mode, *(['--standalone'] if args.standalone else []))
print('----- asciidoctor -----')
print(a)
print('----- crate -----')
print(b)
if args.tree:
    print('----- parser tree -----')
    print(crate(src, '--tree', *mode))
if args.standalone:
    a, b = body_only(a), body_only(b)
print('== same' if norm(a) == norm(b) else '== DIFF')
