#!/usr/bin/env python3
"""Run every seed probe set and compare the result with the recorded baseline.

Usage: seed_status.py [--crlf] [--write-baseline]

probes/baseline.tsv records, for each seed probe, whether the two
implementations agreed at the revision named in its first line. Against that:

    fixed       differed at the baseline, identical now
    regressed   identical at the baseline, differs now   <- look at these first
    still       differed then and differs now
    new         not in the baseline (added since)

Writes seed_status.tsv (set, label, baseline, now) and prints the counts and
the regressed and new-and-differing probes. Use pairs.py / incpairs.py with
`--only LABEL` to see a particular probe's diff.

--write-baseline replaces probes/baseline.tsv in the work directory with the
current results; copy it back into the skill when the seeds are updated.

--crlf is a separate check that leaves seed_status.tsv alone. It converts each
single-file probe with the crate twice, as an LF and as a CRLF document, and
lists the probes whose output changes (seed_crlf.tsv). Asciidoctor drops the
carriage return from every line before parsing, so each probe listed is a
line-ending bug. `pairs.py --crlf --only '^LABEL$' probes/SET.txt` then shows
that probe against Asciidoctor.
"""
import argparse
import glob
import os
import re
import subprocess
import sys

from auditlib import HERE, config

ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
ap.add_argument('--crlf', action='store_true')
ap.add_argument('--write-baseline', action='store_true')
args = ap.parse_args()
os.chdir(HERE)


def run_sets(*extra):
    """{(set, label): 'same' | 'DIFF'} over every probe set. With extra pairs.py
    flags, only the single-file sets are run (incpairs.py does not take them)."""
    result = {}
    for path in sorted(glob.glob('probes/*.txt')):
        name = os.path.basename(path)
        if name.endswith('.inc.txt'):
            if extra:
                continue
            cmd = [sys.executable, 'incpairs.py', '-v', path]
        else:
            cmd = [sys.executable, 'pairs.py', '-v', *extra, path]
        r = subprocess.run(cmd, capture_output=True, text=True)
        found = {}
        for line in r.stdout.split('\n'):
            if line.startswith('DIFF  '):
                found[(name, line[6:].strip())] = 'DIFF'
            elif line.startswith('  same  '):
                found[(name, line[8:].strip())] = 'same'
        # A set that crashed part-way would otherwise just be missing from the
        # counts, and --write-baseline would record a baseline without it.
        tally = re.search(r'^-- (\d+)/(\d+) identical$', r.stdout, re.M)
        if r.returncode != 0 or not tally or int(tally.group(2)) != len(found):
            sys.exit(f"{name}: the run did not complete ({' '.join(cmd[1:])}, exit {r.returncode}, "
                     f"{len(found)} results); nothing was written.\n{r.stderr.strip()[-600:]}")
        result.update(found)
    return result


if args.crlf:
    crlf = run_sets('--crlf-self')
    hits = sorted(k for k, v in crlf.items() if v == 'DIFF')
    with open('seed_crlf.tsv', 'w', encoding='utf-8') as f:
        for (name, label), status in sorted(crlf.items()):
            f.write(f'{name}\t{label}\t{"changes" if status == "DIFF" else "stable"}\n')
    print(f'{len(hits)} of {len(crlf)} single-file seed probes render differently with CRLF line endings:')
    for name, label in hits:
        print(f'  {name}: {label}')
    print('\nper-probe results: seed_crlf.tsv')
    sys.exit(0)

now = run_sets()

base_path = 'probes/baseline.tsv'
if args.write_baseline:
    c = config()
    with open(base_path, 'w', encoding='utf-8') as f:
        f.write(f"# baseline: asciidoc-parser {c['parser_version']} at {c['parser_commit']}, "
                f"Asciidoctor {c['asciidoctor_version']}, asciidoc-html5 {c['html5_version']}, {c['created']}\n")
        for (name, label), status in sorted(now.items()):
            f.write(f'{name}\t{label}\t{status}\n')
    print(f'wrote {base_path}: {len(now)} probes, {sum(1 for s in now.values() if s == "DIFF")} differing')
    sys.exit(0)

base, header = {}, ''
if os.path.exists(base_path):
    for line in open(base_path, encoding='utf-8').read().split('\n'):
        if line.startswith('#'):
            header = line[1:].strip()
        elif line:
            name, label, status = line.split('\t')
            base[(name, label)] = status

groups = {'fixed': [], 'regressed': [], 'still': [], 'unchanged-same': [], 'new-DIFF': [], 'new-same': []}
with open('seed_status.tsv', 'w', encoding='utf-8') as f:
    for key, status in sorted(now.items()):
        was = base.get(key)
        f.write(f'{key[0]}\t{key[1]}\t{was or "-"}\t{status}\n')
        if was is None:
            groups['new-DIFF' if status == 'DIFF' else 'new-same'].append(key)
        elif was == 'DIFF':
            groups['fixed' if status == 'same' else 'still'].append(key)
        else:
            groups['regressed' if status == 'DIFF' else 'unchanged-same'].append(key)

print(header or 'no baseline found: every probe is reported as new')
print(f"{len(now)} seed probes: {len(groups['fixed'])} fixed, {len(groups['still'])} still differ, "
      f"{len(groups['regressed'])} regressed, {len(groups['unchanged-same'])} still identical, "
      f"{len(groups['new-DIFF']) + len(groups['new-same'])} new ({len(groups['new-DIFF'])} differing)")
for title in ('regressed', 'new-DIFF'):
    if groups[title]:
        print(f'\n{title}:')
        for name, label in groups[title]:
            print(f'  {name}: {label}')
print('\nper-probe results: seed_status.tsv')
