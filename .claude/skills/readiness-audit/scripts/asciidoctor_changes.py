#!/usr/bin/env python3
"""List the inputs on which two Asciidoctor releases disagree with each other.

Usage: asciidoctor_changes.py [OLD NEW]        e.g. asciidoctor_changes.py 2.0.26 2.0.27

Without arguments it compares the release the crate tracks with the release the
work directory was set up for (setup.sh with AUDIT_ASCIIDOCTOR_VERSION=<new>).

This is the first step when the crate moves to a newer Asciidoctor release. It
does not run the crate at all: it converts the corpus (the AsciiDoc inputs that
extract_corpus.py finds in the repository) and the single-file seed probes with
both releases and writes
asciidoctor_changes.tsv, one row per input whose HTML changed:

    corpus|probe   id or set   origin or label   -old line || +new line

Each row is a behavior change upstream. Read it next to the release notes: the
crate has to follow the ones that change parsing or the parse output, and its
tests for that behavior (and the vendored suite under ref/asciidoctor/) change
with it. An empty list means the new release changes nothing these inputs
exercise, which is a real result for a patch release.

Missing gems are installed. The include probes are not run (they need files on
disk); run incpairs.py for those after setup against the new release.
"""
import glob
import os
import subprocess
import sys

from auditlib import HERE, Asciidoctor, config, decode, mask_clock, norm, read_probes, usage

usage(__doc__)
if len(sys.argv) == 3:
    old, new = sys.argv[1], sys.argv[2]
elif len(sys.argv) == 1:
    cfg = config()
    old, new = cfg.get('asciidoctor_tracked') or cfg['asciidoctor_version'], cfg['asciidoctor_version']
    if old == new:
        sys.exit(f'This work directory is set up for Asciidoctor {new}, the release the crate tracks, so there is '
                 f'nothing to compare. Name two releases (asciidoctor_changes.py OLD NEW), or set the directory up '
                 f'for the new one: AUDIT_ASCIIDOCTOR_VERSION=<new> bash <skill>/scripts/setup.sh <workdir>.')
else:
    sys.exit('usage: asciidoctor_changes.py [OLD NEW]')
os.chdir(HERE)

for version in (old, new):
    if subprocess.run(['gem', 'list', '-i', 'asciidoctor', '-v', version], capture_output=True).returncode != 0:
        print(f'installing asciidoctor {version}')
        if subprocess.run(['gem', 'install', 'asciidoctor', '-v', version, '--no-document']).returncode != 0 and \
                subprocess.run(['gem', 'install', '--user-install', 'asciidoctor', '-v', version,
                                '--no-document']).returncode != 0:
            sys.exit(f'could not install asciidoctor {version}')

# Extract the corpus now: one left over from an earlier run may come from another
# revision of the repository (setup keeps the folder when it is re-run).
before = open('corpus/origin.txt').read() if os.path.exists('corpus/origin.txt') else None
subprocess.run([sys.executable, 'extract_corpus.py'], check=True)
paths = [p for p in open('corpus/manifest.txt').read().split('\n') if p]
origin = open('corpus/origin.txt').read().split('\n')
if before is not None and before != '\n'.join(origin) and os.path.isdir('out_rs'):
    print('NOTE: the corpus changed since the last corpus run, so out_rs/, out_rb/ and difflist.tsv no longer '
          'line up with it. Re-run run_corpus.sh before using compare.py.')


def first_change(a, b):
    la, lb = a.split('\n'), b.split('\n')
    x, y = next(((x, y) for x, y in zip(la, lb) if x != y), (la[-1] if la else '', lb[-1] if lb else ''))
    return f'-{x[:110]} || +{y[:110]}'


rows = []
for version in (old, new):
    print(f'== corpus with asciidoctor {version} ({len(paths)} inputs)')
    subprocess.run(['ruby', 'rb_convert.rb', 'corpus/manifest.txt', f'out_rb_{version}'], check=True,
                   env=dict(os.environ, AUDIT_RB_VERSION=version))
for i in range(len(paths)):
    try:
        a = open(f'out_rb_{old}/{i}.html', encoding='utf-8', errors='replace').read()
        b = open(f'out_rb_{new}/{i}.html', encoding='utf-8', errors='replace').read()
    except FileNotFoundError:
        continue
    a, b = mask_clock(a), mask_clock(b)
    if a != b:
        rows.append(f'corpus\t{i}\t{origin[i] if i < len(origin) else ""}\t{first_change(a, b)}')
corpus_hits = len(rows)

rb_old, rb_new = Asciidoctor(old), Asciidoctor(new)
probes = 0
for path in sorted(glob.glob('probes/*.txt')):
    if path.endswith('.inc.txt'):
        continue
    for label, shown in read_probes(path):
        probes += 1
        src = decode(shown)
        a, b = norm(mask_clock(rb_old.html(src))), norm(mask_clock(rb_new.html(src)))
        if a != b:
            rows.append(f'probe\t{os.path.basename(path)}\t{label}\t{first_change(a, b)}')

with open('asciidoctor_changes.tsv', 'w', encoding='utf-8') as f:
    f.write('\n'.join(rows) + ('\n' if rows else ''))
print(f'asciidoctor {old} -> {new}: {corpus_hits} of {len(paths)} corpus inputs and '
      f'{len(rows) - corpus_hits} of {probes} seed probes changed -> asciidoctor_changes.tsv')
print(f'corpus rows: `python3 compare.py --ids N` shows the source; `diff out_rb_{old}/N.html out_rb_{new}/N.html` the change')
