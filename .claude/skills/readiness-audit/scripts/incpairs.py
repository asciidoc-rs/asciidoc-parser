#!/usr/bin/env python3
"""Multi-file probes, for include:: directives. Both sides convert a real file on
disk: Asciidoctor.convert_file against the crate through asciidoc-html5's
convert_file.

Usage: incpairs.py [-v] [--safe] [--only REGEX] <probes-file>     (default safe mode: unsafe)

Format:
    @@@ label
    <main.adoc source>
    --- file: name.ext
    <content of that file>
    --- file: sub/other.adoc
    ...

The same visible spellings as pairs.py apply (␠, ␉, ⟦U+XXXX⟧). A file body that
ends with <<NONL>> is written without a final newline. The temporary directory
appears as <DIR> in the output.

File names are relative paths inside the probe's own directory. A name that is
absolute or climbs out with `..` is refused, because it would be written
wherever it points.
"""
import argparse
import difflib
import os
import re
import shutil
import subprocess
import sys
import tempfile

from auditlib import HERE, INCFILE, decode, norm

ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
ap.add_argument('probes')
ap.add_argument('-v', action='store_true')
ap.add_argument('--safe', action='store_true')
ap.add_argument('--only')
args = ap.parse_args()
safe = 'safe' if args.safe else 'unsafe'

probes, cur = [], None
for line in open(args.probes, encoding='utf-8').read().split('\n'):
    if line.startswith('@@@'):
        cur = {'label': line[3:].strip(), 'files': {'main.adoc': []}, 'at': 'main.adoc'}
        probes.append(cur)
    elif cur is None:
        continue
    elif line.startswith('--- file: '):
        name = line[len('--- file: '):].strip()
        inside = os.path.normpath(name)
        if not name or os.path.isabs(name) or inside == '..' or inside.startswith('..' + os.sep):
            sys.exit(f"probe {cur['label']!r}: file name {name!r} must be a relative path inside the probe's directory")
        cur['at'] = name
        cur['files'][name] = []
    else:
        cur['files'][cur['at']].append(line)

RB = ('print Asciidoctor.convert_file(ARGV[0], safe: ARGV[1].to_sym, to_file: false, standalone: false, '
      'logger: Logger.new(File::NULL))')
same = total = 0
for p in probes:
    if args.only and not re.search(args.only, p['label']):
        continue
    total += 1
    d = tempfile.mkdtemp(dir=HERE, prefix='inc.')
    try:
        for name, lines in p['files'].items():
            fp = os.path.join(d, name)
            os.makedirs(os.path.dirname(fp), exist_ok=True)
            body = '\n'.join(lines).rstrip('\n')
            keep = body.endswith('<<NONL>>')
            if keep:
                body = body[:-len('<<NONL>>')]
            with open(fp, 'w', encoding='utf-8', newline='') as f:
                f.write(decode(body) + ('' if keep else '\n'))
        main = os.path.join(d, 'main.adoc')
        try:
            a = subprocess.run(['ruby', '-r', os.path.join(HERE, 'rb_env.rb'), '-e', RB, main, safe],
                               capture_output=True, text=True, timeout=30)
            ah = a.stdout + (('\nRBERR ' + a.stderr[:300]) if a.returncode else '')
        except subprocess.TimeoutExpired:
            ah = 'EXCEPTION: asciidoctor timeout'
        try:
            b = subprocess.run([INCFILE, f'--{safe}', main], capture_output=True, text=True, timeout=30)
            bh = b.stdout + ((f'\nPANIC: exit {b.returncode}: ' + b.stderr[:300]) if b.returncode else '')
        except subprocess.TimeoutExpired:
            bh = 'HANG: no result after 30 seconds'
        ah, bh = norm(ah).replace(d, '<DIR>'), norm(bh).replace(d, '<DIR>')
    finally:
        shutil.rmtree(d, ignore_errors=True)
    if ah == bh:
        same += 1
        if args.v:
            print(f'  same  {p["label"]}')
        continue
    print(f'DIFF  {p["label"]}')
    for name, lines in p['files'].items():
        print(f'   [{name}]')
        print('   | ' + '\n'.join(lines).rstrip('\n').replace('\n', '\n   | '))
    for line in difflib.unified_diff(ah.split('\n'), bh.split('\n'), 'asciidoctor', 'crate', lineterm='', n=0):
        if not line.startswith(('---', '+++', '@@')):
            print('      ' + line[:260])
print(f'-- {same}/{total} identical')
